//! 出站请求的错误。信息中的 URL 都已脱敏（[`crate::redact_url`]），不含请求头、请求体与响应体。

use std::fmt;

/// 超时发生在哪个阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TimeoutPhase {
    /// 建立连接（含 TLS 握手），上限为 `NetConfig::connect_timeout`
    Connect,
    /// 发出请求后等待响应头（含建立连接），上限为 [`crate::Limits::first_byte`]
    FirstByte,
    /// 读响应体时两次收到数据的间隔，上限为 [`crate::Limits::idle`]
    Idle,
    /// 整个请求的时长，上限为 [`crate::Limits::total`]
    Total,
}

impl fmt::Display for TimeoutPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Connect => "connect",
            Self::FirstByte => "waiting for the response",
            Self::Idle => "idle while reading the response",
            Self::Total => "total duration",
        })
    }
}

/// 出站请求的错误。调用方按类别决定是否换来源、是否保留已下载的部分：
/// - `TooLarge` / `Length`：内容与预期不符（[`NetError::is_content_mismatch`]），已下载的部分不可信，应丢弃；
/// - `Connect` / `Tls` / `Timeout` / `Status` / `Blocked`：这个来源暂时或一直不可用，已下载的部分可以留给续传；
/// - `Cancelled`：取消标记被设置；`Io`：本地写入失败；`Config`：客户端配置或 URL 本身不合法。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NetError {
    /// 被出站防护拦截（docs/05 §7）：协议、字面 IP、`localhost`、解析到不允许的地址、重定向次数或跨 origin 的重定向
    #[error("blocked by the outbound guard: {0}")]
    Blocked(String),
    /// 连接、DNS 或传输过程中的错误（含连接被拒绝、响应体读到一半连接断开）
    #[error("connection failed: {0}")]
    Connect(String),
    /// TLS 握手失败。`certificate` 为 true 时是服务器的证书不被信任（过期、签发者未知、主机名不符等），
    /// 常见于公司代理替换证书而根证书没有装进系统
    #[error("TLS handshake failed: {message}")]
    Tls { certificate: bool, message: String },
    /// 超时
    #[error("timed out ({phase}): {url}")]
    Timeout { phase: TimeoutPhase, url: String },
    /// 不是预期的 HTTP 状态（下载：成功为 200 / 206；通用请求不把非 2xx 当作错误）
    #[error("unexpected HTTP status {status} from {url}")]
    Status { status: u16, url: String },
    /// 响应比预期的长度或上限长（立即中止，不写入超出的部分）
    #[error("the response is larger than {limit} bytes")]
    TooLarge { limit: u64 },
    /// 响应结束时的长度与预期不符
    #[error("the response has {actual} bytes, expected {expected}")]
    Length { expected: u64, actual: u64 },
    /// 取消标记被设置
    #[error("cancelled")]
    Cancelled,
    /// 本地文件读写失败
    #[error("local I/O error: {0}")]
    Io(String),
    /// 客户端配置或请求的 URL 不合法
    #[error("invalid configuration: {0}")]
    Config(String),
}

impl NetError {
    /// 内容与预期不符（长度超出或不足）：已下载的部分不可信，调用方应丢弃后再换来源。
    pub fn is_content_mismatch(&self) -> bool {
        matches!(self, Self::TooLarge { .. } | Self::Length { .. })
    }
}
