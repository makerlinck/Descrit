//! 远程推理与凭据端口的内存实现（测试用）：脚本化的 LLM 与区域客户端（记录每次调用）、内存中的凭据、
//! 简化的 base_url 规则。不访问网络。

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use descrit_domain::{RegionInfo, RegionQuery, RegionReply, Timestamp};

use crate::{
    Cancel, ChatReply, ChatRequest, CredentialMeta, EndpointPolicy, Finish, LlmClient, LlmEndpoint,
    ModelListing, RegionCall, RegionClient, RegionEndpoint, RemoteError, RgbaImage, Secret,
    Secrets, SecretsError, SentImage, UnavailableKind,
};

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
}

impl LlmClient for FakeLlm {
    fn chat(
        &self,
        ep: &LlmEndpoint,
        req: &ChatRequest,
        cancel: &Cancel,
    ) -> Result<ChatReply, RemoteError> {
        self.calls.lock().unwrap().push(LlmCall {
            endpoint: ep.clone(),
            request: req.clone(),
        });
        if let Some(r) = self.queued.lock().unwrap().pop_front() {
            return r;
        }
        let handler = self.chat.lock().unwrap().clone();
        handler(ep, req, cancel)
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
type LocateHandler =
    Box<dyn FnMut(&RegionEndpoint, &[RegionQuery], u32) -> Result<RegionReply, RemoteError> + Send>;

/// 脚本化的区域客户端（默认不可用）。处理函数返回的 `RegionReply` 包装成 `RegionCall`，发送的图像尺寸按
/// `max_edge` 等比缩小计算。
pub struct FakeRegion {
    info: Mutex<InfoHandler>,
    locate: Mutex<LocateHandler>,
    infos: Mutex<Vec<RegionEndpoint>>,
    calls: Mutex<Vec<LocateCall>>,
}

impl Default for FakeRegion {
    fn default() -> Self {
        Self {
            info: Mutex::new(Box::new(|_: &RegionEndpoint| Err(unavailable()))),
            locate: Mutex::new(Box::new(|_: &RegionEndpoint, _: &[RegionQuery], _: u32| {
                Err(unavailable())
            })),
            infos: Mutex::new(Vec::new()),
            calls: Mutex::new(Vec::new()),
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
        f: impl FnMut(&RegionEndpoint, &[RegionQuery], u32) -> Result<RegionReply, RemoteError>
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
        _cancel: &Cancel,
    ) -> Result<RegionCall, RemoteError> {
        self.calls.lock().unwrap().push(LocateCall {
            endpoint: ep.clone(),
            image: (image.width, image.height),
            max_edge,
            queries: queries.to_vec(),
            max_boxes_per_query,
        });
        let (width, height) = scaled(image.width, image.height, max_edge);
        let reply = {
            let mut handler = self.locate.lock().unwrap();
            (*handler)(ep, queries, width.max(height))?
        };
        Ok(RegionCall {
            reply,
            sent_image: SentImage {
                width,
                height,
                bytes: u64::from(width) * u64::from(height) / 10,
            },
            latency: Duration::from_millis(5),
            attempts: 1,
        })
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
