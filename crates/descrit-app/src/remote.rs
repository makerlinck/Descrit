//! 远程推理端口（descrit-llm 实现）：LLM 的对话与列出模型，区域提供方的 `/info` 与 `locate`。
//!
//! 端口只传消息与图像，不认识「描述」之类的用途：提示词、解析、对齐、门槛与区域条目的生成都在 domain 与
//! app 中。调用是同步阻塞的，由任务的执行线程（或接口的阻塞线程）调用；取消标记可以从别的线程设置，
//! 在途的请求在 1 秒内中止。
//!
//! `chat` 与 `locate` 无论成功还是失败，都把本次调用的每次 HTTP 尝试（含传输重试）与发送的图像追加到调用方
//! 给出的 [`CallLog`] 中（docs/05 §6.5）：请求体中的图像数据换成占位，不含请求头与凭据；回复体与错误信息中
//! 回显的凭据与图像数据先替换、后截断。

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use descrit_domain::{
    CallAttempt, CallAttemptKind, CallExtraction, CallImage, CallRequest, CallResponse, JsonMode,
    LlmProtocol, LlmReplyVerdict, RegionInfo, RegionQuery, RegionReply, Timestamp,
};

use crate::RgbaImage;

/// 凭据的明文。`Debug` / `Display` 只输出 `***`，不实现 `Serialize`：明文只在注入请求头时用
/// [`Secret::expose`] 取出。
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// 明文（只用于注入请求头与加密存储）。
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// 取消标记：每个任务一个，取消任务或关闭服务时置位。
pub type Cancel = Arc<AtomicBool>;

/// 并发上限的归属：同一 `key` 的请求共用一个先进先出的信号量，许可数为 `permits`。
/// 请求的 `version` 新于登记的、且 `permits` 不同时（修改了提供方的并发数），从这个请求起使用新的信号量，
/// 在途的请求不受影响；`version` 不比登记的新时沿用登记的信号量（较早的配置快照不会把它改回去）。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Limiter {
    /// 如 `llm:<提供方名>`、`region:<提供方名>`
    pub key: String,
    pub permits: u32,
    /// 配置的版本，越新越大（提供方的 updated_at，毫秒）
    pub version: i64,
}

/// 一个 LLM 端点（提供方的连接参数）。
#[derive(Clone, Debug)]
pub struct LlmEndpoint {
    pub protocol: LlmProtocol,
    /// 规范化之后的 base_url（http 或 https，没有末尾的 `/`）；按 `ConfiguredEndpoint` 访问
    pub base_url: String,
    /// None：不发送鉴权头
    pub secret: Option<Secret>,
    /// 每个请求的首字节、读取空闲与总时长
    pub timeout: Duration,
    /// None：不排队（例如测试尚未保存的配置）
    pub limiter: Option<Limiter>,
    /// 传输重试（连接错误、超时、可重试的状态）：任务中为 true；列出模型与测试为 false
    pub retry: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    System,
    User,
    Assistant,
}

/// 消息的一个部分。
#[derive(Clone, Debug)]
pub enum Part {
    Text(String),
    /// 图像：适配器先缩小到长边不超过 `max_edge`（只缩小），再把透明区域合成到白底、编码为 JPEG
    Image {
        image: Arc<RgbaImage>,
        max_edge: u32,
    },
}

#[derive(Clone, Debug)]
pub struct ChatMessage {
    pub role: Role,
    pub parts: Vec<Part>,
}

/// 结构化输出的 schema（`json_mode` 为 `json_schema` 时发送）。
#[derive(Clone, Debug, PartialEq)]
pub struct OutputSchema {
    /// OpenAI 的 `json_schema.name`（`^[A-Za-z0-9_-]{1,64}$`）
    pub name: String,
    pub schema: serde_json::Value,
}

/// 一次对话请求。不发送 temperature、top_p 等采样参数，也不做 assistant 预填（最后一条消息总是 user）。
#[derive(Clone, Debug)]
pub struct ChatRequest {
    /// 上游的模型 id
    pub model: String,
    pub json_mode: JsonMode,
    /// `json_mode` 为 `json_schema` 时必须提供；其余方式忽略
    pub schema: Option<OutputSchema>,
    pub max_output_tokens: u32,
    pub messages: Vec<ChatMessage>,
}

/// 回复如何结束。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finish {
    Stop,
    /// 达到 max_tokens（OpenAI `finish_reason = length`，Anthropic `stop_reason = max_tokens`）
    Truncated,
    /// 模型拒绝回答（OpenAI `message.refusal` 非空或 `finish_reason = content_filter`，Anthropic
    /// `stop_reason = refusal`）
    Refused,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

/// 实际发送的图像（编码之后）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SentImage {
    pub width: u32,
    pub height: u32,
    /// JPEG 的字节数（base64 之前）
    pub bytes: u64,
}

#[derive(Clone, Debug)]
pub struct ChatReply {
    /// OpenAI：`choices[0].message.content`；Anthropic：所有 `text` 块按顺序拼接（忽略 thinking 块）。
    /// 拒绝回答时可以为空
    pub content: String,
    pub finish: Finish,
    pub usage: Option<Usage>,
    /// 最后一次尝试的耗时（不含退避的等待）
    pub latency: Duration,
    /// 尝试的次数（1 + 传输重试的次数）
    pub attempts: u32,
    /// 按消息中出现的顺序
    pub sent_images: Vec<SentImage>,
}

/// 上游的一个模型（`GET /models` 的一项）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelListing {
    pub id: String,
    /// OpenAI 协议的 `owned_by`；没有时为 None
    pub owned_by: Option<String>,
}

/// 暂时不可用的类别（契约 `LlmErrorKind` / `RegionErrorKind` 中与传输有关的部分）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnavailableKind {
    /// 无法建立连接（拒绝连接、域名解析失败、代理错误）
    Connect,
    Timeout,
    /// TLS 握手或证书校验失败
    Tls,
    /// 被出站防护拦截（链路本地等地址，或跨 origin 的重定向）
    Blocked,
    /// 429
    RateLimited,
    /// 5xx（含 529）
    Server,
}

/// 远程调用的失败。`message` 面向开发者，可能含上游错误响应的摘录，但不含凭据的明文
/// （适配器把摘录中出现的明文替换为 `***`）。
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RemoteError {
    /// 连接错误、超时、429、5xx 或被出站防护拦截；`retry` 为 true 时已经过传输重试
    #[error("unavailable ({kind:?}{}): {message}", status.map(|s| format!(", {s}")).unwrap_or_default())]
    Unavailable {
        kind: UnavailableKind,
        status: Option<u16>,
        message: String,
    },
    /// 401 或 403
    #[error("authentication failed ({status}): {message}")]
    Auth { status: u16, message: String },
    /// 404（列出模型时 405 也归为这一类：端点没有这个接口）
    #[error("not found ({status}): {message}")]
    NotFound { status: u16, message: String },
    /// 其它 4xx（如 400、413、422）：请求被拒绝，不重试
    #[error("rejected ({status}): {message}")]
    Rejected { status: u16, message: String },
    /// 2xx 但响应不是预期的形状（无法解析、缺少必填字段、响应体超过上限或被截断）
    #[error("bad response: {0}")]
    BadResponse(String),
    /// 区域提供方 `/info` 的 protocol 不是支持的标识（值在消息中）
    #[error("unsupported protocol: {0}")]
    ProtocolUnsupported(String),
    /// 取消标记被置位
    #[error("cancelled")]
    Cancelled,
}

/// 一步（一个资源的区域定位或画面描述）的调用记录：适配器逐次追加 HTTP 尝试与发送的图像。图像在发出请求的
/// 第一次尝试时才登记，所以一个请求都没有发出（排队时被取消、图像无法编码等）时尝试与图像都为空。
#[derive(Clone, Debug, Default)]
pub struct CallLog {
    pub attempts: Vec<CallAttempt>,
    /// 发送的图像，按首次出现的顺序；同样的字节只列一次
    pub images: Vec<CallImage>,
    /// 下一个请求的第一次尝试的类型（None 为 initial）
    next: Option<CallAttemptKind>,
}

impl CallLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// 下一个请求是修复轮（它的第一次尝试记为 repair）。
    pub fn next_is_repair(&mut self) {
        self.next = Some(CallAttemptKind::Repair);
    }

    /// 适配器：一个请求的一次尝试（`first` 为这个请求的第一次，否则为传输重试）。
    pub fn push(
        &mut self,
        first: bool,
        started_at: Timestamp,
        request: CallRequest,
        response: CallResponse,
        extracted: Option<CallExtraction>,
    ) {
        let kind = if first {
            self.next.take().unwrap_or(CallAttemptKind::Initial)
        } else {
            CallAttemptKind::Retry
        };
        self.attempts.push(CallAttempt {
            kind,
            started_at,
            request,
            response,
            extracted,
        });
    }

    /// 适配器：一个请求中的图像登记之后在清单中的下标（sha256 相同的只列一次；不改变清单）。
    pub fn image_indices(&self, images: &[SentImageRecord]) -> Vec<u32> {
        let mut seen: Vec<&str> = self.images.iter().map(|i| i.sha256.as_str()).collect();
        images
            .iter()
            .map(|image| match seen.iter().position(|s| *s == image.sha256) {
                Some(i) => i as u32,
                None => {
                    seen.push(&image.sha256);
                    (seen.len() - 1) as u32
                }
            })
            .collect()
    }

    /// 适配器：登记一个请求中的图像（在发出它的第一次尝试时；下标同 [`CallLog::image_indices`]）。
    pub fn add_images(&mut self, images: &[SentImageRecord]) {
        for image in images {
            if self.images.iter().any(|i| i.sha256 == image.sha256) {
                continue;
            }
            self.images.push(CallImage {
                index: self.images.len() as u32,
                media_type: image.media_type.clone(),
                width: image.sent.width,
                height: image.sent.height,
                bytes: image.sent.bytes,
                sha256: image.sha256.clone(),
                max_edge: image.max_edge,
            });
        }
    }

    /// 最后一次尝试的回复的解析结论（调用方判断之后填入；没有提取出内容时不变）。
    pub fn set_verdict(&mut self, verdict: LlmReplyVerdict) {
        if let Some(e) = self.attempts.last_mut().and_then(|a| a.extracted.as_mut()) {
            e.verdict = verdict;
        }
    }
}

/// 适配器编码好的一张图像（记入 [`CallLog`]）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentImageRecord {
    pub sent: SentImage,
    pub media_type: String,
    /// 发送的字节的 SHA-256
    pub sha256: String,
    /// 编码时的长边上限
    pub max_edge: u32,
}

pub trait LlmClient: Send + Sync {
    /// 一次对话（`retry` 为 true 时含传输重试）。每次尝试追加到 `log`（成功与失败都是）。
    fn chat(
        &self,
        ep: &LlmEndpoint,
        req: &ChatRequest,
        log: &mut CallLog,
        cancel: &Cancel,
    ) -> Result<ChatReply, RemoteError>;

    /// 端点上的模型：分页的列表全部取回，按 id 升序、去重，至多 2000 项。
    fn list_models(
        &self,
        ep: &LlmEndpoint,
        cancel: &Cancel,
    ) -> Result<Vec<ModelListing>, RemoteError>;

    /// 按发送时同样的规则编码图像（长边不超过 `max_edge`，只缩小；合成到白底、编码为 JPEG），返回发送的字节。
    /// 用于按调用记录重新生成发送的图像。
    fn encode_image(&self, image: &RgbaImage, max_edge: u32) -> Result<Vec<u8>, RemoteError>;
}

/// 一个区域提供方的连接参数。
#[derive(Clone, Debug)]
pub struct RegionEndpoint {
    /// 规范化之后的 base_url；在其后拼接 `/info`、`/locate`
    pub base_url: String,
    /// 以 `Authorization: Bearer` 发送；None 时不发送
    pub secret: Option<Secret>,
    pub timeout: Duration,
    pub limiter: Option<Limiter>,
    pub retry: bool,
}

/// 一次 `locate` 的结果。
#[derive(Clone, Debug)]
pub struct RegionCall {
    pub reply: RegionReply,
    pub sent_image: SentImage,
    pub latency: Duration,
    pub attempts: u32,
}

pub trait RegionClient: Send + Sync {
    /// `GET {base}/info`。protocol 不是 `descrit.region.v1` 时为 [`RemoteError::ProtocolUnsupported`]。
    fn info(&self, ep: &RegionEndpoint, cancel: &Cancel) -> Result<RegionInfo, RemoteError>;

    /// `POST {base}/locate`：一张图片（先缩小到长边不超过 `max_edge`，合成到白底、编码为 JPEG）与全部查询。
    /// 每次尝试追加到 `log`（成功与失败都是）。
    #[allow(clippy::too_many_arguments)]
    fn locate(
        &self,
        ep: &RegionEndpoint,
        image: &RgbaImage,
        max_edge: u32,
        queries: &[RegionQuery],
        max_boxes_per_query: u32,
        log: &mut CallLog,
        cancel: &Cancel,
    ) -> Result<RegionCall, RemoteError>;

    /// 同 [`LlmClient::encode_image`]（区域提供方收到的图像）。
    fn encode_image(&self, image: &RgbaImage, max_edge: u32) -> Result<Vec<u8>, RemoteError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_redacted() {
        let s = Secret::new("sk-very-secret");
        assert_eq!(format!("{s:?}"), "***");
        assert_eq!(format!("{s}"), "***");
        assert_eq!(s.expose(), "sk-very-secret");
        let ep = LlmEndpoint {
            protocol: LlmProtocol::OpenAi,
            base_url: "http://127.0.0.1:1/v1".into(),
            secret: Some(s),
            timeout: Duration::from_secs(10),
            limiter: None,
            retry: true,
        };
        assert!(!format!("{ep:?}").contains("sk-very-secret"));
    }
}
