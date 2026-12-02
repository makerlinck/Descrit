//! 通用请求（[`crate::Client::send`]）：请求、响应与每个请求的限制。

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use http::header::{AUTHORIZATION, COOKIE, HeaderName, PROXY_AUTHORIZATION};
use http::{HeaderMap, Method};

use crate::guard::Policy;
use crate::redact::redact_url;

/// 每个请求的限制。超时为 None 时用客户端的 `NetConfig::read_timeout`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// 发出请求（含建立连接与重定向的每一跳）到收到响应头的最长等待，超过时为 `Timeout { phase: FirstByte }`
    pub first_byte: Option<Duration>,
    /// 读响应体时两次收到数据的最长间隔，超过时为 `Timeout { phase: Idle }`
    pub idle: Option<Duration>,
    /// 整个请求（含重定向与读完响应体）的时长上限，超过时为 `Timeout { phase: Total }`；None 为不限
    pub total: Option<Duration>,
    /// 响应体的长度上限，超过时立即中止（`TooLarge`）
    pub max_body: u64,
}

impl Limits {
    /// 默认的响应体上限：16 MiB。
    pub const DEFAULT_MAX_BODY: u64 = 16 << 20;
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            first_byte: None,
            idle: None,
            total: None,
            max_body: Self::DEFAULT_MAX_BODY,
        }
    }
}

/// 一个 HTTP 请求。
///
/// 请求头中的 `Authorization`、`Proxy-Authorization`、`Cookie` 以及名称含 `api-key` / `token` 的头会被标记为
/// 敏感（[`http::HeaderValue::set_sensitive`]），标记为敏感的头不会带到另一个 origin 的重定向目标。
/// 错误与日志不含请求头与请求体；`Debug` 只输出方法、脱敏后的 URL、请求头的名称与请求体的长度。
#[derive(Clone)]
pub struct Request {
    pub method: Method,
    pub url: String,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
    pub policy: Policy,
    pub limits: Limits,
    /// 取消标记：可以从别的线程设置，等待连接、响应头与每一块响应体时都会检查
    pub cancel: Option<Arc<AtomicBool>>,
}

impl Request {
    pub fn new(method: Method, url: impl Into<String>, policy: Policy) -> Self {
        Self {
            method,
            url: url.into(),
            headers: HeaderMap::new(),
            body: Vec::new(),
            policy,
            limits: Limits::default(),
            cancel: None,
        }
    }

    pub fn get(url: impl Into<String>, policy: Policy) -> Self {
        Self::new(Method::GET, url, policy)
    }

    pub fn post(url: impl Into<String>, policy: Policy, body: Vec<u8>) -> Self {
        Self {
            body,
            ..Self::new(Method::POST, url, policy)
        }
    }
}

/// 一个 HTTP 响应（重定向已跟随）。非 2xx 也作为响应返回，不是错误。`Debug` 只输出状态、请求头的名称与
/// 响应体的长度（响应头可能带 `Set-Cookie`，响应体可能回显请求内容）。
#[derive(Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Response {
    /// 响应体摘录的最大长度（字节）。
    pub const EXCERPT_LIMIT: usize = 1024;

    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// 响应体的开头（至多 1 KiB，按 UTF-8 解码，无效的字节替换为 U+FFFD），用于错误信息与日志。
    pub fn excerpt(&self) -> String {
        let head = &self.body[..self.body.len().min(Self::EXCERPT_LIMIT)];
        let mut text = String::from_utf8_lossy(head).into_owned();
        if text.len() > Self::EXCERPT_LIMIT {
            let mut end = Self::EXCERPT_LIMIT;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        text
    }
}

/// 请求头的名称（不含值）。
fn header_names(headers: &HeaderMap) -> Vec<&str> {
    headers.keys().map(HeaderName::as_str).collect()
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("url", &redact_url(&self.url))
            .field("headers", &header_names(&self.headers))
            .field("body_len", &self.body.len())
            .field("policy", &self.policy)
            .field("limits", &self.limits)
            .field(
                "cancelled",
                &self.cancel.as_ref().map(|c| c.load(Ordering::SeqCst)),
            )
            .finish()
    }
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Response")
            .field("status", &self.status)
            .field("headers", &header_names(&self.headers))
            .field("body_len", &self.body.len())
            .finish()
    }
}

/// 名称表示凭据的请求头。
pub(crate) fn is_sensitive_header(name: &HeaderName) -> bool {
    let n = name.as_str();
    *name == AUTHORIZATION
        || *name == PROXY_AUTHORIZATION
        || *name == COOKIE
        || n.contains("api-key")
        || n.contains("token")
}

/// 把表示凭据的请求头标记为敏感。
pub(crate) fn mark_sensitive(headers: &mut HeaderMap) {
    for (name, value) in headers.iter_mut() {
        if is_sensitive_header(name) {
            value.set_sensitive(true);
        }
    }
}

/// 去掉敏感的请求头（重定向到另一个 origin 时）。
pub(crate) fn strip_sensitive(headers: &mut HeaderMap) {
    let names: Vec<HeaderName> = headers
        .iter()
        .filter(|(name, value)| value.is_sensitive() || is_sensitive_header(name))
        .map(|(name, _)| name.clone())
        .collect();
    for name in names {
        headers.remove(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    #[test]
    fn sensitive_headers() {
        let mut h = HeaderMap::new();
        h.insert(AUTHORIZATION, HeaderValue::from_static("Bearer x"));
        h.insert("x-api-key", HeaderValue::from_static("k"));
        h.insert("x-goog-api-key", HeaderValue::from_static("k"));
        h.insert("content-type", HeaderValue::from_static("application/json"));
        let mut custom = HeaderValue::from_static("secret");
        custom.set_sensitive(true);
        h.insert("x-custom", custom);
        mark_sensitive(&mut h);
        assert!(h[AUTHORIZATION].is_sensitive());
        assert!(h["x-api-key"].is_sensitive());
        assert!(!h["content-type"].is_sensitive());
        assert!(!format!("{h:?}").contains("Bearer"));
        strip_sensitive(&mut h);
        assert_eq!(
            h.keys().map(HeaderName::as_str).collect::<Vec<_>>(),
            ["content-type"]
        );
    }

    #[test]
    fn debug_omits_header_values_and_bodies() {
        let mut req = Request::post(
            "https://user:pw@api.example.com/v1/chat?key=secret#frag",
            Policy::PublicHttps,
            b"{\"prompt\":\"private\"}".to_vec(),
        );
        req.headers
            .insert(AUTHORIZATION, HeaderValue::from_static("Bearer sk-123"));
        req.headers
            .insert("x-trace", HeaderValue::from_static("visible-name-only"));
        let shown = format!("{req:?}");
        for secret in [
            "pw",
            "secret",
            "frag",
            "sk-123",
            "private",
            "visible-name-only",
        ] {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
        assert!(shown.contains("POST") && shown.contains("api.example.com/v1/chat"));
        assert!(shown.contains("authorization") && shown.contains("body_len: 20"));

        let mut headers = HeaderMap::new();
        headers.insert("set-cookie", HeaderValue::from_static("session=abc"));
        let resp = Response {
            status: 401,
            headers,
            body: b"echo: Bearer sk-123".to_vec(),
        };
        let shown = format!("{resp:?}");
        assert!(
            !shown.contains("abc") && !shown.contains("sk-123"),
            "{shown}"
        );
        assert!(
            shown.contains("401") && shown.contains("set-cookie") && shown.contains("body_len: 19")
        );
    }

    #[test]
    fn excerpt_is_at_most_one_kib() {
        let r = |body: Vec<u8>| Response {
            status: 500,
            headers: HeaderMap::new(),
            body,
        };
        assert_eq!(r(b"oops".to_vec()).excerpt(), "oops");
        assert_eq!(r(vec![b'a'; 5000]).excerpt().len(), 1024);
        // 多字节字符与无效字节：不超过 1 KiB，且在字符边界截断
        let text = "错".repeat(1000);
        assert!(r(text.into_bytes()).excerpt().len() <= 1024);
        assert!(r(vec![0xff; 2000]).excerpt().len() <= 1024);
        assert!(!r(Vec::new()).is_success());
    }
}
