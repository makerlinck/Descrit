//! 远程推理与凭据端口的内存实现（测试用）：脚本化的 LLM 与区域客户端（记录每次调用）、内存中的凭据、
//! 简化的 base_url 规则。不访问网络。
//!
//! 调用记录按结果模拟 HTTP 尝试（[`fake_attempts`]）：成功的回复之前有 `attempts - 1` 次 503（传输重试），
//! `Unavailable` 在端点的 `retry` 为 true 时为 3 次尝试，处理函数返回的 `Cancelled` 为一次没有响应的尝试（在途的
//! 请求被中止），在本地拒绝（status 0）没有尝试；同真实的适配器，进入时取消标记已经置位的调用不调用处理函数，
//! 直接返回 `Cancelled`，没有尝试。图像在第一次尝试时登记。图像的「编码」是确定的假字节（[`fake_jpeg`]），
//! `encode_image` 给出同样的字节；`change_encoding` 之后给出不同的字节（模拟生成图像的处理方式在之后的版本中
//! 变了）。每次调用结束时的调用记录另存一份（[`FakeLlm::logs`]、[`FakeRegion::logs`]）。

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use descrit_domain::{
    CallExtraction, CallRequest, CallResponse, CallUsage, LlmReplyVerdict, RegionInfo, RegionQuery,
    RegionReply, Timestamp, sha256_of,
};
use serde_json::json;

use crate::{
    CallLog, Cancel, ChatReply, ChatRequest, CredentialMeta, EndpointPolicy, Finish, LlmClient,
    LlmEndpoint, ModelListing, Part, RegionCall, RegionClient, RegionEndpoint, RemoteError,
    RgbaImage, Secret, Secrets, SecretsError, SentImage, SentImageRecord, UnavailableKind,
};

/// 尝试的开始时间（固定）。
const FAKE_STARTED_MS: i64 = 1_700_000_000_000;

/// 假的 JPEG：长边缩小到 `max_edge` 之后的尺寸与像素的哈希（确定的）；`changed` 时另加一个后缀。
pub fn fake_jpeg(image: &RgbaImage, max_edge: u32, changed: bool) -> Vec<u8> {
    let (w, h) = scaled(image.width, image.height, max_edge);
    let variant = if changed { " v2" } else { "" };
    format!("fake-jpeg {w}x{h} {}{variant}", sha256_of(&image.pixels)).into_bytes()
}

/// 一张发送的图像（假的 JPEG 字节）。
fn fake_image(image: &RgbaImage, max_edge: u32, changed: bool) -> SentImageRecord {
    let jpeg = fake_jpeg(image, max_edge, changed);
    let (width, height) = scaled(image.width, image.height, max_edge);
    SentImageRecord {
        sent: SentImage {
            width,
            height,
            bytes: jpeg.len() as u64,
        },
        media_type: "image/jpeg".into(),
        sha256: sha256_of(&jpeg),
        max_edge,
    }
}

/// 一次调用的结果（模拟尝试用）。
pub enum FakeOutcome<'a> {
    /// 2xx；之前有 `attempts - 1` 次 503
    Ok {
        attempts: u32,
        body: String,
        extracted: Option<CallExtraction>,
    },
    Err(&'a RemoteError),
}

/// 按结果把模拟的 HTTP 尝试追加到调用记录（规则见模块文档）；`images` 在第一次尝试时登记。
pub fn fake_attempts(
    log: &mut CallLog,
    retry: bool,
    url: &str,
    body: &str,
    images: &[SentImageRecord],
    outcome: FakeOutcome,
) {
    let mut push = |first: bool,
                    status: Option<u16>,
                    error: Option<String>,
                    reply: Option<String>,
                    extracted| {
        if first {
            log.add_images(images);
        }
        log.push(
            first,
            Timestamp::from_unix_millis(FAKE_STARTED_MS),
            CallRequest {
                method: "POST".into(),
                url: url.into(),
                body: body.into(),
            },
            CallResponse {
                status,
                error,
                latency_ms: 5.0,
                body_bytes: reply.as_ref().map_or(0, |b| b.len() as u64),
                body: reply,
                truncated: false,
            },
            extracted,
        );
    };
    let failed = |s: u16| Some(format!("{{\"error\":\"HTTP {s}\"}}"));
    match outcome {
        FakeOutcome::Ok {
            attempts,
            body,
            extracted,
        } => {
            for i in 1..attempts.max(1) {
                push(i == 1, Some(503), None, failed(503), None);
            }
            push(attempts <= 1, Some(200), None, Some(body), extracted);
        }
        FakeOutcome::Err(e) => match e {
            RemoteError::Cancelled => push(true, None, Some("cancelled".into()), None, None),
            RemoteError::Unavailable {
                status, message, ..
            } => {
                for i in 0..if retry { 3 } else { 1 } {
                    let error = status.is_none().then(|| message.clone());
                    push(i == 0, *status, error, status.and_then(failed), None);
                }
            }
            RemoteError::Auth { status, .. }
            | RemoteError::NotFound { status, .. }
            | RemoteError::Rejected { status, .. } => {
                if *status != 0 {
                    push(true, Some(*status), None, failed(*status), None);
                }
            }
            RemoteError::BadResponse(_) | RemoteError::ProtocolUnsupported(_) => {
                push(true, Some(200), None, Some("not json".into()), None);
            }
        },
    }
}

/// 一次 LLM 对话的记录。
#[derive(Clone, Debug)]
pub struct LlmCall {
    pub endpoint: LlmEndpoint,
    pub request: ChatRequest,
}

type ChatHandler = Arc<
    dyn Fn(&LlmEndpoint, &ChatRequest, &Cancel) -> Result<ChatReply, RemoteError> + Send + Sync,
>;
type ListHandler = Box<dyn FnMut(&LlmEndpoint) -> Result<Vec<ModelListing>, RemoteError> + Send>;

/// 脚本化的 LLM 客户端：先按顺序用完排队的回复（[`FakeLlm::push_chat`]），之后用处理函数（默认为不可用）。
pub struct FakeLlm {
    queued: Mutex<VecDeque<Result<ChatReply, RemoteError>>>,
    chat: Mutex<ChatHandler>,
    list: Mutex<ListHandler>,
    calls: Mutex<Vec<LlmCall>>,
    listings: Mutex<Vec<LlmEndpoint>>,
    encoding_changed: AtomicBool,
    logs: Mutex<Vec<CallLog>>,
}

fn unavailable() -> RemoteError {
    RemoteError::Unavailable {
        kind: UnavailableKind::Connect,
        status: None,
        message: "no fake reply configured".into(),
    }
}

impl Default for FakeLlm {
    fn default() -> Self {
        Self {
            queued: Mutex::new(VecDeque::new()),
            chat: Mutex::new(Arc::new(|_: &LlmEndpoint, _: &ChatRequest, _: &Cancel| {
                Err(unavailable())
            })),
            list: Mutex::new(Box::new(|_: &LlmEndpoint| Err(unavailable()))),
            calls: Mutex::new(Vec::new()),
            listings: Mutex::new(Vec::new()),
            encoding_changed: AtomicBool::new(false),
            logs: Mutex::new(Vec::new()),
        }
    }
}

/// 一个正常结束的回复。
pub fn chat_reply(content: impl Into<String>) -> ChatReply {
    ChatReply {
        content: content.into(),
        finish: Finish::Stop,
        usage: None,
        latency: Duration::from_millis(5),
        attempts: 1,
        sent_images: Vec::new(),
    }
}

impl FakeLlm {
    /// 排队一个回复（先于处理函数使用）。
    pub fn push_chat(&self, reply: Result<ChatReply, RemoteError>) {
        self.queued.lock().unwrap().push_back(reply);
    }

    /// 处理函数之间互斥执行。
    pub fn on_chat(
        &self,
        mut f: impl FnMut(&LlmEndpoint, &ChatRequest) -> Result<ChatReply, RemoteError> + Send + 'static,
    ) {
        self.on_chat_cancellable(move |ep, req, _| f(ep, req));
    }

    /// 同 `on_chat`，处理函数另外拿到取消标记（模拟在途请求被中止）。处理函数之间互斥执行。
    pub fn on_chat_cancellable(
        &self,
        f: impl FnMut(&LlmEndpoint, &ChatRequest, &Cancel) -> Result<ChatReply, RemoteError>
        + Send
        + 'static,
    ) {
        let f = Mutex::new(f);
        *self.chat.lock().unwrap() = Arc::new(move |ep, req, cancel| {
            (*f.lock().unwrap_or_else(std::sync::PoisonError::into_inner))(ep, req, cancel)
        });
    }

    /// 处理函数可以同时执行（模拟多个在途请求）。
    pub fn on_chat_concurrent(
        &self,
        f: impl Fn(&LlmEndpoint, &ChatRequest, &Cancel) -> Result<ChatReply, RemoteError>
        + Send
        + Sync
        + 'static,
    ) {
        *self.chat.lock().unwrap() = Arc::new(f);
    }

    pub fn on_list(
        &self,
        f: impl FnMut(&LlmEndpoint) -> Result<Vec<ModelListing>, RemoteError> + Send + 'static,
    ) {
        *self.list.lock().unwrap() = Box::new(f);
    }

    pub fn calls(&self) -> Vec<LlmCall> {
        self.calls.lock().unwrap().clone()
    }

    /// 列出模型时用的端点。
    pub fn listings(&self) -> Vec<LlmEndpoint> {
        self.listings.lock().unwrap().clone()
    }

    /// 之后编码出的图像字节与之前的不同。
    pub fn change_encoding(&self) {
        self.encoding_changed.store(true, Ordering::SeqCst);
    }

    /// 每次 `chat` 结束时调用方的调用记录（按调用的顺序）。
    pub fn logs(&self) -> Vec<CallLog> {
        self.logs.lock().unwrap().clone()
    }
}

impl LlmClient for FakeLlm {
    fn chat(
        &self,
        ep: &LlmEndpoint,
        req: &ChatRequest,
        log: &mut CallLog,
        cancel: &Cancel,
    ) -> Result<ChatReply, RemoteError> {
        self.calls.lock().unwrap().push(LlmCall {
            endpoint: ep.clone(),
            request: req.clone(),
        });
        if cancel.load(Ordering::SeqCst) {
            self.logs.lock().unwrap().push(log.clone());
            return Err(RemoteError::Cancelled);
        }
        // 请求体的原文：消息与图像的占位（不含凭据）
        let changed = self.encoding_changed.load(Ordering::SeqCst);
        let images: Vec<SentImageRecord> = req
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .filter_map(|p| match p {
                Part::Image { image, max_edge } => Some(fake_image(image, *max_edge, changed)),
                Part::Text(_) => None,
            })
            .collect();
        let mut indices = log.image_indices(&images).into_iter();
        let messages: Vec<_> = req
            .messages
            .iter()
            .map(|m| {
                let parts: Vec<_> = m
                    .parts
                    .iter()
                    .map(|p| match p {
                        Part::Text(text) => json!({"type": "text", "text": text}),
                        Part::Image { .. } => {
                            json!({"type": "image", "data": {"$image": indices.next()}})
                        }
                    })
                    .collect();
                json!({"role": format!("{:?}", m.role).to_lowercase(), "content": parts})
            })
            .collect();
        let body = json!({
            "model": req.model,
            "max_tokens": req.max_output_tokens,
            "messages": messages,
        })
        .to_string();
        let url = format!("{}/chat/completions", ep.base_url);
        let queued = self.queued.lock().unwrap().pop_front();
        let result = match queued {
            Some(r) => r,
            None => {
                let handler = self.chat.lock().unwrap().clone();
                handler(ep, req, cancel)
            }
        };
        match &result {
            Ok(r) => {
                let finish = match r.finish {
                    Finish::Stop => ("stop", LlmReplyVerdict::Ok),
                    Finish::Truncated => ("length", LlmReplyVerdict::Truncated),
                    Finish::Refused => ("content_filter", LlmReplyVerdict::Refused),
                };
                let usage = r.usage.map(|u| CallUsage {
                    input_tokens: u.input_tokens.unwrap_or(0),
                    output_tokens: u.output_tokens.unwrap_or(0),
                });
                fake_attempts(
                    log,
                    ep.retry,
                    &url,
                    &body,
                    &images,
                    FakeOutcome::Ok {
                        attempts: r.attempts,
                        body: json!({"content": r.content, "finish_reason": finish.0}).to_string(),
                        extracted: Some(CallExtraction::new(
                            Some(r.content.clone()),
                            None,
                            Some(finish.0.into()),
                            usage,
                            finish.1,
                        )),
                    },
                );
            }
            Err(e) => fake_attempts(log, ep.retry, &url, &body, &images, FakeOutcome::Err(e)),
        }
        self.logs.lock().unwrap().push(log.clone());
        result.map(|mut r| {
            if r.sent_images.is_empty() {
                r.sent_images = images.iter().map(|i| i.sent).collect();
            }
            r
        })
    }

    fn list_models(
        &self,
        ep: &LlmEndpoint,
        _cancel: &Cancel,
    ) -> Result<Vec<ModelListing>, RemoteError> {
        self.listings.lock().unwrap().push(ep.clone());
        let mut handler = self.list.lock().unwrap();
        (*handler)(ep)
    }

    fn encode_image(&self, image: &RgbaImage, max_edge: u32) -> Result<Vec<u8>, RemoteError> {
        let changed = self.encoding_changed.load(Ordering::SeqCst);
        Ok(fake_jpeg(image, max_edge, changed))
    }
}

/// 一次 `locate` 的记录。
#[derive(Clone, Debug)]
pub struct LocateCall {
    pub endpoint: RegionEndpoint,
    pub image: (u32, u32),
    pub max_edge: u32,
    pub queries: Vec<RegionQuery>,
    pub max_boxes_per_query: u32,
}

type InfoHandler = Box<dyn FnMut(&RegionEndpoint) -> Result<RegionInfo, RemoteError> + Send>;
type LocateHandler = Box<
    dyn FnMut(&RegionEndpoint, &[RegionQuery], u32, &Cancel) -> Result<RegionReply, RemoteError>
        + Send,
>;

/// 脚本化的区域客户端（默认不可用）。处理函数返回的 `RegionReply` 包装成 `RegionCall`，发送的图像尺寸按
/// `max_edge` 等比缩小计算。
pub struct FakeRegion {
    info: Mutex<InfoHandler>,
    locate: Mutex<LocateHandler>,
    infos: Mutex<Vec<RegionEndpoint>>,
    calls: Mutex<Vec<LocateCall>>,
    encoding_changed: AtomicBool,
    logs: Mutex<Vec<CallLog>>,
}

impl Default for FakeRegion {
    fn default() -> Self {
        Self {
            info: Mutex::new(Box::new(|_: &RegionEndpoint| Err(unavailable()))),
            locate: Mutex::new(Box::new(
                |_: &RegionEndpoint, _: &[RegionQuery], _: u32, _: &Cancel| Err(unavailable()),
            )),
            infos: Mutex::new(Vec::new()),
            calls: Mutex::new(Vec::new()),
            encoding_changed: AtomicBool::new(false),
            logs: Mutex::new(Vec::new()),
        }
    }
}

impl FakeRegion {
    pub fn on_info(
        &self,
        f: impl FnMut(&RegionEndpoint) -> Result<RegionInfo, RemoteError> + Send + 'static,
    ) {
        *self.info.lock().unwrap() = Box::new(f);
    }

    /// 处理函数的参数：端点、查询、发送的图像的长边。
    pub fn on_locate(
        &self,
        mut f: impl FnMut(&RegionEndpoint, &[RegionQuery], u32) -> Result<RegionReply, RemoteError>
        + Send
        + 'static,
    ) {
        self.on_locate_cancellable(move |ep, queries, edge, _| f(ep, queries, edge));
    }

    /// 同 `on_locate`，处理函数另外拿到取消标记。
    pub fn on_locate_cancellable(
        &self,
        f: impl FnMut(&RegionEndpoint, &[RegionQuery], u32, &Cancel) -> Result<RegionReply, RemoteError>
        + Send
        + 'static,
    ) {
        *self.locate.lock().unwrap() = Box::new(f);
    }

    pub fn infos(&self) -> Vec<RegionEndpoint> {
        self.infos.lock().unwrap().clone()
    }

    pub fn calls(&self) -> Vec<LocateCall> {
        self.calls.lock().unwrap().clone()
    }

    /// 之后编码出的图像字节与之前的不同。
    pub fn change_encoding(&self) {
        self.encoding_changed.store(true, Ordering::SeqCst);
    }

    /// 每次 `locate` 结束时调用方的调用记录（按调用的顺序）。
    pub fn logs(&self) -> Vec<CallLog> {
        self.logs.lock().unwrap().clone()
    }
}

/// 只缩小、按长边等比。
fn scaled(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let long = width.max(height);
    if long <= max_edge || long == 0 {
        return (width, height);
    }
    let f = f64::from(max_edge) / f64::from(long);
    let s = |v: u32| ((f64::from(v) * f).round() as u32).max(1);
    (s(width), s(height))
}

impl RegionClient for FakeRegion {
    fn info(&self, ep: &RegionEndpoint, _cancel: &Cancel) -> Result<RegionInfo, RemoteError> {
        self.infos.lock().unwrap().push(ep.clone());
        let mut handler = self.info.lock().unwrap();
        (*handler)(ep)
    }

    fn locate(
        &self,
        ep: &RegionEndpoint,
        image: &RgbaImage,
        max_edge: u32,
        queries: &[RegionQuery],
        max_boxes_per_query: u32,
        log: &mut CallLog,
        cancel: &Cancel,
    ) -> Result<RegionCall, RemoteError> {
        self.calls.lock().unwrap().push(LocateCall {
            endpoint: ep.clone(),
            image: (image.width, image.height),
            max_edge,
            queries: queries.to_vec(),
            max_boxes_per_query,
        });
        if cancel.load(Ordering::SeqCst) {
            self.logs.lock().unwrap().push(log.clone());
            return Err(RemoteError::Cancelled);
        }
        let changed = self.encoding_changed.load(Ordering::SeqCst);
        let sent_image = fake_image(image, max_edge, changed);
        let index = log.image_indices(std::slice::from_ref(&sent_image))[0];
        let sent = sent_image.sent;
        let body = json!({
            "image": {"data": {"$image": index}, "width": sent.width, "height": sent.height},
            "queries": queries.iter().map(|q| json!({"id": q.id, "text": q.text})).collect::<Vec<_>>(),
            "max_boxes_per_query": max_boxes_per_query,
        })
        .to_string();
        let url = format!("{}/locate", ep.base_url);
        let reply = {
            let mut handler = self.locate.lock().unwrap();
            (*handler)(ep, queries, sent.width.max(sent.height), cancel)
        };
        let images = [sent_image];
        match &reply {
            Ok(r) => fake_attempts(
                log,
                ep.retry,
                &url,
                &body,
                &images,
                FakeOutcome::Ok {
                    attempts: 1,
                    body: json!({"model": r.model, "results": r.results.len()}).to_string(),
                    extracted: None,
                },
            ),
            Err(e) => fake_attempts(log, ep.retry, &url, &body, &images, FakeOutcome::Err(e)),
        }
        self.logs.lock().unwrap().push(log.clone());
        Ok(RegionCall {
            reply: reply?,
            sent_image: sent,
            latency: Duration::from_millis(5),
            attempts: 1,
        })
    }

    fn encode_image(&self, image: &RgbaImage, max_edge: u32) -> Result<Vec<u8>, RemoteError> {
        let changed = self.encoding_changed.load(Ordering::SeqCst);
        Ok(fake_jpeg(image, max_edge, changed))
    }
}

/// 内存中的凭据。
#[derive(Default)]
pub struct MemSecrets {
    entries: Mutex<BTreeMap<String, (Secret, Timestamp)>>,
    /// 置位后每个操作都失败
    pub fail: std::sync::atomic::AtomicBool,
}

impl MemSecrets {
    fn check(&self) -> Result<(), SecretsError> {
        if self.fail.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(SecretsError("injected failure".into()));
        }
        Ok(())
    }

    /// 直接删除（模拟凭据文件与数据库不一致，例如换了一份凭据文件）。
    pub fn delete_raw(&self, name: &str) {
        self.entries.lock().unwrap().remove(name);
    }

    /// 明文（测试断言用）。
    pub fn plaintext(&self, name: &str) -> Option<String> {
        self.entries
            .lock()
            .unwrap()
            .get(name)
            .map(|(s, _)| s.expose().to_string())
    }
}

impl Secrets for MemSecrets {
    fn list(&self) -> Result<Vec<CredentialMeta>, SecretsError> {
        self.check()?;
        Ok(self
            .entries
            .lock()
            .unwrap()
            .iter()
            .map(|(name, (_, at))| CredentialMeta {
                name: name.clone(),
                updated_at: *at,
            })
            .collect())
    }

    fn get(&self, name: &str) -> Result<Option<Secret>, SecretsError> {
        self.check()?;
        Ok(self
            .entries
            .lock()
            .unwrap()
            .get(name)
            .map(|(s, _)| s.clone()))
    }

    fn put(&self, name: &str, secret: &Secret, now: Timestamp) -> Result<bool, SecretsError> {
        self.check()?;
        Ok(self
            .entries
            .lock()
            .unwrap()
            .insert(name.to_string(), (secret.clone(), now))
            .is_none())
    }

    fn delete(&self, name: &str) -> Result<bool, SecretsError> {
        self.check()?;
        Ok(self.entries.lock().unwrap().remove(name).is_some())
    }
}

/// 简化的 base_url 规则：http 或 https，有主机，不带用户信息、查询串与片段；去掉首尾空白与末尾的 `/`。
#[derive(Default)]
pub struct SimpleEndpoints;

impl EndpointPolicy for SimpleEndpoints {
    fn base_url(&self, raw: &str) -> Result<String, String> {
        let s = raw.trim();
        let rest = s
            .strip_prefix("http://")
            .or_else(|| s.strip_prefix("https://"))
            .ok_or("base_url must be an http or https URL")?;
        let host = rest.split('/').next().unwrap_or("");
        if host.is_empty() {
            return Err("base_url must have a host".into());
        }
        if s.contains(['?', '#']) || host.contains('@') {
            return Err("base_url must not contain user info, a query or a fragment".into());
        }
        Ok(s.trim_end_matches('/').to_string())
    }
}

/// 一个能用的 `RegionInfo`。
pub fn region_info(model: &str) -> RegionInfo {
    RegionInfo {
        protocol: descrit_domain::REGION_PROTOCOL.into(),
        model: model.into(),
        revision: None,
        adapter: None,
        max_queries: 32,
        max_image_edge: None,
    }
}

/// 共享的远程端口（Harness 持有）。
#[derive(Clone, Default)]
pub struct RemotePorts {
    pub llm: Arc<FakeLlm>,
    pub region: Arc<FakeRegion>,
    pub secrets: Arc<MemSecrets>,
}
