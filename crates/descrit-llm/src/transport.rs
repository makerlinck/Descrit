//! 传输：发出请求、对失败分类、传输重试（含 Retry-After）与取消。
//!
//! - 每个请求的首字节、读取空闲与总时长都取端点的 `timeout`，响应体至多 [`MAX_RESPONSE_BYTES`]；
//! - 连接错误、超时与协议的可重试状态（`Call::retryable`）在端点的 `retry` 为 true 时至多重试 2 次，
//!   之前分别等待 [`BACKOFF`]；响应带 `Retry-After`（秒数或 HTTP 日期）时改为等待它，上限 [`MAX_RETRY_AFTER`]；
//! - 401、403 为 `Auth`，`Call::not_found` 中的状态（404，列出模型时还有 405）为 `NotFound`，都不重试；
//!   408 为 `Unavailable`（超时），429 为 `Unavailable`（限流），5xx 为 `Unavailable`（服务端），其余 4xx 为
//!   `Rejected`；是否重试按 `Call::retryable`，`Call::should_retry_header` 为 true 时（Anthropic）响应头
//!   `x-should-retry` 优先：为 `true` 时重试、为 `false` 时不重试（401、403 与 not_found 的状态除外）；
//! - 取消标记传给 descrit-net（在途的请求数十毫秒内中止），退避的等待也随时响应取消；
//! - 错误信息只含脱敏的 URL、状态与上游响应体的摘录（至多 1 KiB）；摘录中回显的凭据明文替换为 `***`、发送的
//!   图像数据替换为占位，先替换、后截断（[`Scrub`]）；日志不记录请求头与请求体；
//! - 给出 [`Recorder`] 时，每次尝试（含传输重试）都追加到调用记录中：方法、脱敏的 URL、请求体的原文（图像已换成
//!   占位）、状态或错误的说明、耗时与回复体（同样替换）。请求中的图像在第一次尝试时登记；一个请求都没有发出
//!   （发出之前就被取消）时记录中什么都没有。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use descrit_app::{CallLog, Cancel, Limiter, RemoteError, SentImageRecord, UnavailableKind};
use descrit_domain::CallRequest;
use descrit_net::{
    Client, HeaderMap, HeaderValue, Limits, NetError, Origin, Policy, Request, Response, header,
    redact_url,
};

use crate::limiter::{Limiters, Permit};
use crate::record::{self, Scrub};

/// 响应体的上限：4 MiB。超出时立即中止，按无效的响应处理（`BadResponse`）。
pub const MAX_RESPONSE_BYTES: u64 = 4 << 20;

/// 传输重试之前的等待（第 1 次、第 2 次重试）。重试的次数就是它的长度。
pub const BACKOFF: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(4)];

/// 遵从 `Retry-After` 时等待的上限。
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);

/// 等待时检查取消标记的间隔。
pub(crate) const CANCEL_POLL: Duration = Duration::from_millis(25);

/// 退避的等待（测试可以注入不真正等待的实现，断言等待的时长）。
pub trait Sleeper: Send + Sync {
    /// 等待 `duration`。期间 `cancel` 被置位时尽快返回 false（真实的实现至多晚 25 ms）。
    fn sleep(&self, duration: Duration, cancel: &AtomicBool) -> bool;
}

/// 真实的等待：按 25 ms 的间隔检查取消标记。
#[derive(Clone, Copy, Debug, Default)]
pub struct ThreadSleeper;

impl Sleeper for ThreadSleeper {
    fn sleep(&self, duration: Duration, cancel: &AtomicBool) -> bool {
        let deadline = Instant::now() + duration;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return false;
            }
            let now = Instant::now();
            if now >= deadline {
                return true;
            }
            std::thread::sleep((deadline - now).min(CANCEL_POLL));
        }
    }
}

/// 一类调用的传输参数。
pub(crate) struct Call<'a> {
    /// 日志中的操作名，如 `openai chat`
    pub what: &'static str,
    pub timeout: Duration,
    pub retry: bool,
    /// 可重试的状态
    pub retryable: &'static [u16],
    /// 遵从响应头 `x-should-retry`（Anthropic）
    pub should_retry_header: bool,
    /// 归为 `NotFound` 的状态
    pub not_found: &'static [u16],
    /// 错误信息与回复中回显的凭据与图像数据的替换
    pub scrub: &'a Scrub,
}

/// 成功（2xx）的一次调用。
pub(crate) struct Success {
    pub response: Response,
    /// 最后一次尝试的耗时
    pub latency: Duration,
    /// 尝试的次数
    pub attempts: u32,
}

/// 把每次尝试追加到调用记录中。
pub(crate) struct Recorder<'a> {
    pub log: &'a mut CallLog,
    /// 请求体的原文（图像数据已换成占位）
    pub body: String,
    /// 请求中的图像（第一次尝试时登记）
    pub images: Vec<SentImageRecord>,
}

/// 一次尝试的失败。
struct Failure {
    error: RemoteError,
    retryable: bool,
    retry_after: Option<Duration>,
}

impl Failure {
    fn fatal(error: RemoteError) -> Self {
        Self {
            error,
            retryable: false,
            retry_after: None,
        }
    }
}

/// LLM 与区域客户端共用的传输：descrit-net 客户端、退避的等待与每个提供方的信号量。
pub(crate) struct Transport {
    net: Client,
    sleeper: Arc<dyn Sleeper>,
    limiters: Limiters,
}

impl Transport {
    pub(crate) fn new(net: Client, sleeper: Arc<dyn Sleeper>) -> Self {
        Self {
            net,
            sleeper,
            limiters: Limiters::default(),
        }
    }

    /// 取得提供方的一个许可（`limiter` 为 None 时不排队）。排队时响应取消。
    pub(crate) fn acquire(
        &self,
        limiter: Option<&Limiter>,
        cancel: &Cancel,
    ) -> Result<Option<Permit>, RemoteError> {
        if cancel.load(Ordering::SeqCst) {
            return Err(RemoteError::Cancelled);
        }
        match limiter {
            Some(l) => self.limiters.acquire(l, cancel).map(Some),
            None => Ok(None),
        }
    }

    /// 发出请求（含传输重试），返回 2xx 的响应；其余按模块文档分类为错误。给出 `recorder` 时每次尝试都记入
    /// 调用记录（成功与失败都是）。
    pub(crate) fn execute(
        &self,
        call: &Call<'_>,
        request: Request,
        mut recorder: Option<&mut Recorder<'_>>,
        cancel: &Cancel,
    ) -> Result<Success, RemoteError> {
        let shown = redact_url(&request.url);
        let method = request.method.to_string();
        let max_attempts = if call.retry {
            1 + BACKOFF.len() as u32
        } else {
            1
        };
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            if cancel.load(Ordering::SeqCst) {
                return Err(RemoteError::Cancelled);
            }
            let mut req = request.clone();
            req.limits = Limits {
                first_byte: Some(call.timeout),
                idle: Some(call.timeout),
                total: Some(call.timeout),
                max_body: MAX_RESPONSE_BYTES,
            };
            req.cancel = Some(cancel.clone());
            let started_at = record::now();
            let started = Instant::now();
            let outcome = self.net.send(req);
            let latency = started.elapsed();
            let mut record_attempt =
                |status: Option<u16>, error: Option<String>, body: Option<&[u8]>| {
                    if let Some(r) = recorder.as_deref_mut() {
                        if attempt == 1 {
                            r.log.add_images(&r.images);
                        }
                        r.log.push(
                            attempt == 1,
                            started_at,
                            CallRequest {
                                method: method.clone(),
                                url: shown.clone(),
                                body: r.body.clone(),
                            },
                            record::response(status, error, latency, body, call.scrub),
                            None,
                        );
                    }
                };
            let failure = match outcome {
                Ok(response) if response.is_success() => {
                    record_attempt(Some(response.status), None, Some(&response.body));
                    tracing::debug!(
                        what = call.what,
                        url = %shown,
                        status = response.status,
                        attempt,
                        latency_ms = latency.as_millis() as u64,
                        "remote call succeeded"
                    );
                    return Ok(Success {
                        response,
                        latency,
                        attempts: attempt,
                    });
                }
                Ok(response) => {
                    record_attempt(Some(response.status), None, Some(&response.body));
                    classify_status(call, &shown, &response)
                }
                Err(e) => {
                    let failure = classify_net(e);
                    let shown_error = call.scrub.error(failure.error.clone()).to_string();
                    record_attempt(None, Some(shown_error), None);
                    failure
                }
            };
            let error = call.scrub.error(failure.error);
            if error == RemoteError::Cancelled {
                tracing::debug!(what = call.what, url = %shown, attempt, "remote call cancelled");
                return Err(error);
            }
            if !failure.retryable || attempt >= max_attempts {
                tracing::debug!(
                    what = call.what,
                    url = %shown,
                    attempt,
                    latency_ms = latency.as_millis() as u64,
                    error = %error,
                    "remote call failed"
                );
                return Err(error);
            }
            let wait = failure
                .retry_after
                .map(|d| d.min(MAX_RETRY_AFTER))
                .unwrap_or(BACKOFF[(attempt - 1) as usize]);
            tracing::info!(
                what = call.what,
                url = %shown,
                attempt,
                wait_ms = wait.as_millis() as u64,
                error = %error,
                "remote call failed, retrying"
            );
            if !self.sleeper.sleep(wait, cancel) {
                return Err(RemoteError::Cancelled);
            }
        }
    }
}

/// 按配置的 base_url 访问（`ConfiguredEndpoint`：只允许这个 origin）。
pub(crate) fn endpoint_policy(base_url: &str) -> Result<Policy, RemoteError> {
    Origin::parse(base_url)
        .map(|origin| Policy::ConfiguredEndpoint { origin })
        .map_err(|message| RemoteError::Unavailable {
            kind: UnavailableKind::Connect,
            status: None,
            message,
        })
}

/// `{base}{path}`（base 没有末尾的 `/`，path 以 `/` 开头）。
pub(crate) fn join(base_url: &str, path: &str) -> String {
    format!("{}{path}", base_url.trim_end_matches('/'))
}

/// JSON 请求的公共请求头。
pub(crate) fn json_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
}

/// 带凭据的请求头的值。凭据含有不能出现在请求头中的字符（如换行）时为 `Auth`（status 为 0：没有发出请求）。
pub(crate) fn secret_header(value: String) -> Result<HeaderValue, RemoteError> {
    let mut v = HeaderValue::from_str(&value).map_err(|_| RemoteError::Auth {
        status: 0,
        message: "the credential contains characters that cannot be sent in an HTTP header".into(),
    })?;
    v.set_sensitive(true);
    Ok(v)
}

fn classify_status(call: &Call<'_>, shown: &str, response: &Response) -> Failure {
    let status = response.status;
    let (excerpt, _) = call.scrub.excerpt(&response.body, Response::EXCERPT_LIMIT);
    let excerpt = excerpt.trim();
    let message = if excerpt.is_empty() {
        format!("HTTP {status} from {shown}")
    } else {
        format!("HTTP {status} from {shown}: {excerpt}")
    };
    if matches!(status, 401 | 403) {
        return Failure::fatal(RemoteError::Auth { status, message });
    }
    if call.not_found.contains(&status) {
        return Failure::fatal(RemoteError::NotFound { status, message });
    }
    let header = if call.should_retry_header {
        should_retry(&response.headers)
    } else {
        None
    };
    let retryable = header.unwrap_or_else(|| call.retryable.contains(&status));
    let unavailable = |kind| RemoteError::Unavailable {
        kind,
        status: Some(status),
        message: message.clone(),
    };
    let error = match status {
        408 => unavailable(UnavailableKind::Timeout),
        429 => unavailable(UnavailableKind::RateLimited),
        500..=599 => unavailable(UnavailableKind::Server),
        400..=499 => RemoteError::Rejected {
            status,
            message: message.clone(),
        },
        _ => RemoteError::BadResponse(message.clone()),
    };
    if !retryable {
        return Failure::fatal(error);
    }
    Failure {
        error,
        retryable: true,
        retry_after: retry_after(&response.headers, SystemTime::now()),
    }
}

/// 响应头 `x-should-retry`：`true` / `false`，其它值与没有时为 None。
fn should_retry(headers: &HeaderMap) -> Option<bool> {
    match headers.get("x-should-retry")?.to_str().ok()?.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn classify_net(error: NetError) -> Failure {
    let message = error.to_string();
    let unavailable = |kind, retryable| Failure {
        error: RemoteError::Unavailable {
            kind,
            status: None,
            message: message.clone(),
        },
        retryable,
        retry_after: None,
    };
    match error {
        NetError::Cancelled => Failure::fatal(RemoteError::Cancelled),
        NetError::Connect(_) => unavailable(UnavailableKind::Connect, true),
        NetError::Timeout { .. } => unavailable(UnavailableKind::Timeout, true),
        NetError::Tls { .. } => unavailable(UnavailableKind::Tls, false),
        NetError::Blocked(_) => unavailable(UnavailableKind::Blocked, false),
        NetError::TooLarge { .. } | NetError::Length { .. } => {
            Failure::fatal(RemoteError::BadResponse(message))
        }
        // 通用请求不把非 2xx 当作错误，这里只为完整
        NetError::Status { status, .. } => Failure::fatal(match status {
            401 | 403 => RemoteError::Auth { status, message },
            400..=499 => RemoteError::Rejected { status, message },
            _ => RemoteError::Unavailable {
                kind: UnavailableKind::Server,
                status: Some(status),
                message,
            },
        }),
        NetError::Io(_) | NetError::Config(_) => unavailable(UnavailableKind::Connect, false),
    }
}

/// `Retry-After`：非负整数秒，或 HTTP 日期（相对 `now`，已过去时为 0）。无法解析时为 None。
pub(crate) fn retry_after(headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
    let value = headers.get(header::RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = value.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let when = httpdate::parse_http_date(value).ok()?;
    Some(when.duration_since(now).unwrap_or(Duration::ZERO))
}

/// 去掉开头的 BOM（U+FEFF 的 UTF-8 字节）。
pub(crate) fn strip_bom(body: &[u8]) -> &[u8] {
    body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body)
}

/// 响应体按 UTF-8 解码（无效的字节替换为 U+FFFD）后解析为 JSON。无效时错误信息带响应开头的摘录（至多 200 个
/// 字符，回显的凭据与图像数据先替换、后截断）。
pub(crate) fn parse_json_body(
    what: &str,
    body: &[u8],
    scrub: &Scrub,
) -> Result<serde_json::Value, RemoteError> {
    let text = String::from_utf8_lossy(strip_bom(body));
    serde_json::from_str(&text).map_err(|e| {
        RemoteError::BadResponse(format!(
            "{what}: the response is not valid JSON ({e}): {}",
            scrub.head(strip_bom(body), 200)
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use descrit_app::Secret;

    fn headers(value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::RETRY_AFTER, HeaderValue::from_str(value).unwrap());
        h
    }

    #[test]
    fn retry_after_accepts_seconds_and_http_dates() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!(
            retry_after(&headers("7"), now),
            Some(Duration::from_secs(7))
        );
        assert_eq!(retry_after(&headers(" 0 "), now), Some(Duration::ZERO));
        let later = httpdate::fmt_http_date(now + Duration::from_secs(12));
        assert_eq!(
            retry_after(&headers(&later), now),
            Some(Duration::from_secs(12))
        );
        let earlier = httpdate::fmt_http_date(now - Duration::from_secs(12));
        assert_eq!(retry_after(&headers(&earlier), now), Some(Duration::ZERO));
        assert_eq!(retry_after(&headers("soon"), now), None);
        assert_eq!(retry_after(&headers("-3"), now), None);
        assert_eq!(retry_after(&HeaderMap::new(), now), None);
    }

    #[test]
    fn secrets_are_redacted_from_errors() {
        let secret = Secret::new("sk-plain");
        let e = Scrub::new(Some(&secret)).error(RemoteError::Auth {
            status: 401,
            message: "bad key sk-plain (sk-plain)".into(),
        });
        assert_eq!(
            e,
            RemoteError::Auth {
                status: 401,
                message: "bad key *** (***)".into()
            }
        );
        assert_eq!(Scrub::new(Some(&Secret::new(""))).text("abc"), "abc");
        assert_eq!(Scrub::new(None).text("abc"), "abc");
    }

    /// 错误信息中的摘录：先替换、后截断，跨过 1 KiB 边界的凭据不留下一部分明文。
    #[test]
    fn excerpts_are_redacted_before_they_are_cut() {
        let secret = Secret::new("sk-straddling-0123456789");
        let scrub = Scrub::new(Some(&secret));
        let call = Call {
            what: "test",
            timeout: Duration::from_secs(1),
            retry: false,
            retryable: &[],
            should_retry_header: false,
            not_found: &[],
            scrub: &scrub,
        };
        let mut body = vec![b'x'; Response::EXCERPT_LIMIT - 10];
        body.extend_from_slice(b"sk-straddling-0123456789");
        let f = classify_status(
            &call,
            "http://h/x",
            &Response {
                status: 422,
                headers: HeaderMap::new(),
                body: body.clone(),
            },
        );
        let RemoteError::Rejected { message, .. } = f.error else {
            panic!("{:?}", f.error);
        };
        assert!(message.ends_with("x***"), "{message}");
        assert!(!message.contains("sk-"));
        // 解析失败的摘录（200 个字符）同样
        let mut body = vec![b'x'; 190];
        body.extend_from_slice(b"sk-straddling-0123456789");
        let RemoteError::BadResponse(m) = parse_json_body("t", &body, &scrub).unwrap_err() else {
            panic!();
        };
        assert!(m.ends_with("x***") && !m.contains("sk-"), "{m}");
    }

    #[test]
    fn statuses_are_classified() {
        let call = Call {
            what: "test",
            timeout: Duration::from_secs(1),
            retry: true,
            retryable: &[408, 429, 500, 529],
            should_retry_header: false,
            not_found: &[404, 405],
            scrub: &Scrub::default(),
        };
        let resp = |status| Response {
            status,
            headers: HeaderMap::new(),
            body: b"upstream says no".to_vec(),
        };
        let f = classify_status(&call, "http://h/x", &resp(401));
        assert!(matches!(f.error, RemoteError::Auth { status: 401, .. }) && !f.retryable);
        let f = classify_status(&call, "http://h/x", &resp(403));
        assert!(matches!(f.error, RemoteError::Auth { status: 403, .. }));
        let f = classify_status(&call, "http://h/x", &resp(405));
        assert!(matches!(f.error, RemoteError::NotFound { status: 405, .. }));
        let f = classify_status(&call, "http://h/x", &resp(429));
        assert!(
            matches!(
                f.error,
                RemoteError::Unavailable {
                    kind: UnavailableKind::RateLimited,
                    status: Some(429),
                    ..
                }
            ) && f.retryable
        );
        let f = classify_status(&call, "http://h/x", &resp(529));
        assert!(
            matches!(
                f.error,
                RemoteError::Unavailable {
                    kind: UnavailableKind::Server,
                    ..
                }
            ) && f.retryable
        );
        let f = classify_status(&call, "http://h/x", &resp(502));
        assert!(
            matches!(
                f.error,
                RemoteError::Unavailable {
                    kind: UnavailableKind::Server,
                    status: Some(502),
                    ..
                }
            ) && !f.retryable
        );
        let f = classify_status(&call, "http://h/x", &resp(413));
        match f.error {
            RemoteError::Rejected { status, message } => {
                assert_eq!(status, 413);
                assert_eq!(message, "HTTP 413 from http://h/x: upstream says no");
            }
            other => panic!("{other:?}"),
        }
        let f = classify_status(&call, "http://h/x", &resp(304));
        assert!(matches!(f.error, RemoteError::BadResponse(_)));
        let f = classify_status(&call, "http://h/x", &resp(408));
        assert!(
            matches!(
                f.error,
                RemoteError::Unavailable {
                    kind: UnavailableKind::Timeout,
                    status: Some(408),
                    ..
                }
            ) && f.retryable
        );
        // 不遵从 x-should-retry 时忽略它
        let with = |status, value: &'static str| {
            let mut headers = HeaderMap::new();
            headers.insert("x-should-retry", HeaderValue::from_static(value));
            Response {
                status,
                headers,
                body: Vec::new(),
            }
        };
        assert!(!classify_status(&call, "http://h/x", &with(502, "true")).retryable);
        assert!(classify_status(&call, "http://h/x", &with(529, "false")).retryable);
    }

    #[test]
    fn should_retry_header_overrides_the_status_list() {
        let call = Call {
            what: "test",
            timeout: Duration::from_secs(1),
            retry: true,
            retryable: crate::anthropic::RETRYABLE,
            should_retry_header: true,
            not_found: &[404],
            scrub: &Scrub::default(),
        };
        let resp = |status, value: Option<&'static str>| {
            let mut headers = HeaderMap::new();
            if let Some(v) = value {
                headers.insert("x-should-retry", HeaderValue::from_static(v));
            }
            Response {
                status,
                headers,
                body: Vec::new(),
            }
        };
        for status in [408, 429, 500, 502, 503, 504, 529] {
            assert!(
                classify_status(&call, "u", &resp(status, None)).retryable,
                "{status}"
            );
            let f = classify_status(&call, "u", &resp(status, Some("false")));
            assert!(!f.retryable, "{status}");
            assert!(
                matches!(f.error, RemoteError::Unavailable { .. }),
                "{status}"
            );
        }
        // 列表之外的状态：头为 true 时重试，错误的类别不变
        let f = classify_status(&call, "u", &resp(409, Some("true")));
        assert!(f.retryable);
        assert!(matches!(f.error, RemoteError::Rejected { status: 409, .. }));
        assert!(!classify_status(&call, "u", &resp(409, None)).retryable);
        assert!(!classify_status(&call, "u", &resp(409, Some("maybe"))).retryable);
        // 鉴权失败与不存在不看这个头
        assert!(!classify_status(&call, "u", &resp(401, Some("true"))).retryable);
        assert!(!classify_status(&call, "u", &resp(404, Some("true"))).retryable);
    }

    #[test]
    fn net_errors_are_classified() {
        let f = classify_net(NetError::Connect("refused".into()));
        assert!(f.retryable);
        assert!(matches!(
            f.error,
            RemoteError::Unavailable {
                kind: UnavailableKind::Connect,
                ..
            }
        ));
        let f = classify_net(NetError::Timeout {
            phase: descrit_net::TimeoutPhase::FirstByte,
            url: "http://h/".into(),
        });
        assert!(f.retryable);
        let f = classify_net(NetError::Tls {
            certificate: true,
            message: "bad".into(),
        });
        assert!(!f.retryable);
        assert!(matches!(
            f.error,
            RemoteError::Unavailable {
                kind: UnavailableKind::Tls,
                ..
            }
        ));
        let f = classify_net(NetError::Blocked("link-local".into()));
        assert!(matches!(
            f.error,
            RemoteError::Unavailable {
                kind: UnavailableKind::Blocked,
                ..
            }
        ));
        assert!(matches!(
            classify_net(NetError::TooLarge { limit: 1 }).error,
            RemoteError::BadResponse(_)
        ));
        assert!(matches!(
            classify_net(NetError::Length {
                expected: 2,
                actual: 1
            })
            .error,
            RemoteError::BadResponse(_)
        ));
        assert_eq!(
            classify_net(NetError::Cancelled).error,
            RemoteError::Cancelled
        );
    }

    #[test]
    fn thread_sleeper_stops_when_cancelled() {
        let cancel = AtomicBool::new(true);
        let started = Instant::now();
        assert!(!ThreadSleeper.sleep(Duration::from_secs(10), &cancel));
        assert!(started.elapsed() < Duration::from_secs(1));
        let cancel = AtomicBool::new(false);
        assert!(ThreadSleeper.sleep(Duration::from_millis(30), &cancel));
    }

    #[test]
    fn json_bodies_are_decoded_leniently() {
        let v = parse_json_body("t", b"\xef\xbb\xbf{\"a\":\"x\xffy\"}", &Scrub::default()).unwrap();
        assert_eq!(v["a"], "x\u{fffd}y");
        let scrub = Scrub::new(Some(&Secret::new("sk-1")));
        let e = parse_json_body("t", b"not json sk-1", &scrub).unwrap_err();
        match e {
            RemoteError::BadResponse(m) => assert!(m.contains("***") && !m.contains("sk-1")),
            other => panic!("{other:?}"),
        }
    }
}
