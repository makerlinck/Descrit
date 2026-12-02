//! 鉴权与 Host 校验。
//!
//! - 会话 cookie `descrit_session`（浏览器）或 `Authorization: Bearer <token>`（脚本）；
//! - token 比较使用常量时间；会话只保存在内存中，重启后需要重新登录；
//! - 会话空闲（自最近一次通过会话鉴权的 HTTP 请求起）超过 `session_idle` 后失效；Bearer token 不受影响；
//! - 所有路由都校验 Host（防止 DNS rebinding），失败时返回 403 forbidden；
//! - 来源校验（防止跨站请求）：WebSocket 握手与所有写请求的 `Origin` 必须是服务自身的来源，
//!   或其主机在 allowed_hosts 中；写请求没有 `Origin` 时按 `Sec-Fetch-Site` 判断。

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::ApiState;
use crate::error::ApiError;

pub const SESSION_COOKIE: &str = "descrit_session";
/// 内存中最多保留的会话数，超出时清空最早的一批（重新登录即可）。
const MAX_SESSIONS: usize = 1024;

/// 常量时间比较（长度不同时立即返回 false，长度本身不保密）。
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 随机 32 字节，十六进制。
pub fn random_token() -> String {
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).expect("OS random source available");
    descrit_domain::hex_lower(&buf)
}

struct Session {
    id: String,
    last_used: Instant,
}

/// 会话（内存中）。空闲超过 `idle` 后失效。
#[derive(Clone)]
pub struct Sessions {
    list: Arc<Mutex<Vec<Session>>>,
    idle: Duration,
}

impl Sessions {
    pub fn new(idle: Duration) -> Self {
        Self {
            list: Arc::default(),
            idle,
        }
    }

    pub fn create(&self) -> String {
        let id = random_token();
        let now = Instant::now();
        let mut list = self.list.lock().expect("sessions lock");
        list.retain(|s| now.duration_since(s.last_used) <= self.idle);
        if list.len() >= MAX_SESSIONS {
            list.drain(..MAX_SESSIONS / 2);
        }
        list.push(Session {
            id: id.clone(),
            last_used: now,
        });
        id
    }

    /// 常量时间查找（逐个比较全部会话）；返回下标。
    fn find(list: &[Session], id: &str) -> Option<usize> {
        list.iter().enumerate().fold(None, |found, (i, s)| {
            if constant_time_eq(s.id.as_bytes(), id.as_bytes()) {
                Some(i)
            } else {
                found
            }
        })
    }

    /// 会话有效时刷新空闲计时并返回 true；已过期的会话被删除。
    pub fn touch(&self, id: &str) -> bool {
        let now = Instant::now();
        let mut list = self.list.lock().expect("sessions lock");
        match Self::find(&list, id) {
            Some(i) if now.duration_since(list[i].last_used) <= self.idle => {
                list[i].last_used = now;
                true
            }
            Some(i) => {
                list.remove(i);
                false
            }
            None => false,
        }
    }

    /// 会话是否仍然有效（不刷新空闲计时）。
    pub fn alive(&self, id: &str) -> bool {
        let list = self.list.lock().expect("sessions lock");
        Self::find(&list, id)
            .is_some_and(|i| Instant::now().duration_since(list[i].last_used) <= self.idle)
    }

    pub fn remove(&self, id: &str) {
        self.list
            .lock()
            .expect("sessions lock")
            .retain(|s| s.id != id);
    }
}

/// 通过会话 cookie 鉴权的请求所属的会话（WebSocket 连接据此在会话过期后关闭）。
#[derive(Clone, Debug)]
pub struct SessionId(pub String);

pub fn session_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == SESSION_COOKIE)
        .map(|(_, v)| v.to_string())
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
}

/// 鉴权结果。
enum Auth {
    Bearer,
    Session(String),
}

/// 校验 Bearer token 或会话 cookie；会话有效时刷新它的空闲计时。
fn authenticate(state: &ApiState, headers: &HeaderMap) -> Option<Auth> {
    if let Some(token) = bearer(headers) {
        return constant_time_eq(token.as_bytes(), state.config.token.as_bytes())
            .then_some(Auth::Bearer);
    }
    session_cookie(headers)
        .filter(|id| state.sessions.touch(id))
        .map(Auth::Session)
}

pub async fn require_auth(State(state): State<ApiState>, mut req: Request, next: Next) -> Response {
    match authenticate(&state, req.headers()) {
        Some(Auth::Session(id)) => {
            req.extensions_mut().insert(SessionId(id));
            next.run(req).await
        }
        Some(Auth::Bearer) => next.run(req).await,
        None => ApiError::unauthorized().into_response(),
    }
}

/// 允许的 Host：loopback 名称与配置中的 allowed_hosts（不区分大小写，忽略端口）。
#[derive(Clone)]
pub struct HostAllowList {
    /// Host 校验：loopback 名称 + 配置
    hosts: Arc<HashSet<String>>,
    /// 来源校验：只有配置中的主机可以不看 scheme 与端口
    configured: Arc<HashSet<String>>,
}

impl HostAllowList {
    pub fn new(extra: &[String]) -> Self {
        let configured: HashSet<String> = extra
            .iter()
            .map(|h| strip_port(&h.to_ascii_lowercase()).to_string())
            .collect();
        let mut hosts: HashSet<String> = ["127.0.0.1", "localhost", "[::1]"]
            .into_iter()
            .map(String::from)
            .collect();
        hosts.extend(configured.iter().cloned());
        Self {
            hosts: Arc::new(hosts),
            configured: Arc::new(configured),
        }
    }

    pub fn allows(&self, host: &str) -> bool {
        self.hosts.contains(strip_port(&host.to_ascii_lowercase()))
    }

    /// `origin` 与服务自身的来源（`http://` + 请求的 Host）完全一致，即 scheme、主机、端口都相同；
    /// 或其主机在配置的 allowed_hosts 中（例如经 HTTPS 反向代理访问）。
    /// loopback 名称不能只凭主机通过：同一台机器上其它端口的网页是不同的来源。
    pub fn origin_allowed(&self, origin: &str, request_host: Option<&str>) -> bool {
        let origin = origin.trim().to_ascii_lowercase();
        let Some((scheme, authority)) = origin.split_once("://") else {
            return false; // 例如 "null"
        };
        if authority.is_empty() || authority.contains(['/', '?', '#', '@']) {
            return false;
        }
        let own = request_host
            .is_some_and(|h| scheme == "http" && authority == h.trim().to_ascii_lowercase());
        own || (matches!(scheme, "http" | "https")
            && self.configured.contains(strip_port(authority)))
    }
}

/// `example.com:8080` → `example.com`；`[::1]:8080` → `[::1]`。
fn strip_port(host: &str) -> &str {
    if host.starts_with('[') {
        return host.find(']').map_or(host, |i| &host[..=i]);
    }
    match host.rsplit_once(':') {
        Some((h, port)) if !h.contains(':') && port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host,
    }
}

fn header_str(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn request_host(req: &Request) -> Option<String> {
    header_str(req.headers(), header::HOST)
        .map(str::to_string)
        .or_else(|| req.uri().authority().map(|a| a.to_string()))
}

pub async fn check_host(State(allow): State<HostAllowList>, req: Request, next: Next) -> Response {
    match request_host(&req) {
        Some(host) if allow.allows(&host) => next.run(req).await,
        _ => ApiError::forbidden("host not allowed").into_response(),
    }
}

/// WebSocket 握手：带 `Origin` 时必须是允许的来源；不带（脚本）时放行。
pub fn handshake_origin_allowed(allow: &HostAllowList, headers: &HeaderMap) -> bool {
    match header_str(headers, header::ORIGIN) {
        Some(origin) => allow.origin_allowed(origin, header_str(headers, header::HOST)),
        None => true,
    }
}

/// 写请求的来源（契约 README「写请求来源」）：
/// - 除 GET / HEAD / OPTIONS 外的请求，带 `Origin` 时必须是允许的来源；
/// - 不带 `Origin` 但带 `Sec-Fetch-Site` 时，其值必须是 `same-origin` 或 `none`；
/// - 两者都不带（脚本）时放行，照常鉴权。
pub fn write_origin_allowed(allow: &HostAllowList, method: &Method, headers: &HeaderMap) -> bool {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return true;
    }
    if let Some(origin) = header_str(headers, header::ORIGIN) {
        return allow.origin_allowed(origin, header_str(headers, header::HOST));
    }
    match header_str(headers, header::HeaderName::from_static("sec-fetch-site")) {
        Some(site) => matches!(site.trim(), "same-origin" | "none"),
        None => true,
    }
}

pub async fn check_write_origin(
    State(allow): State<HostAllowList>,
    req: Request,
    next: Next,
) -> Response {
    if write_origin_allowed(&allow, req.method(), req.headers()) {
        next.run(req).await
    } else {
        ApiError::forbidden("cross-origin request not allowed").into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_allow_list() {
        let allow = HostAllowList::new(&["Descrit.Example.com:443".into()]);
        for ok in [
            "127.0.0.1:8080",
            "localhost",
            "LOCALHOST:1",
            "[::1]:8080",
            "[::1]",
            "descrit.example.com",
        ] {
            assert!(allow.allows(ok), "{ok}");
        }
        for bad in [
            "evil.com",
            "127.0.0.2",
            "localhost.evil.com",
            "[::2]:80",
            "",
        ] {
            assert!(!allow.allows(bad), "{bad}");
        }
    }

    #[test]
    fn origin_must_match_own_origin_or_configured_host() {
        let allow = HostAllowList::new(&["descrit.lan".into()]);
        let own = Some("127.0.0.1:8080");
        for ok in [
            "http://127.0.0.1:8080",
            "HTTP://127.0.0.1:8080",
            "https://descrit.lan",
            "http://descrit.lan:9000",
        ] {
            assert!(allow.origin_allowed(ok, own), "{ok}");
        }
        for bad in [
            "http://127.0.0.1:9999", // 同一主机、不同端口
            "http://127.0.0.1",
            "https://127.0.0.1:8080", // scheme 不同
            "http://localhost:8080",  // 主机名不同即为不同来源
            "http://evil.com",
            "ftp://descrit.lan",
            "null",
            "http://127.0.0.1:8080/path",
            "",
        ] {
            assert!(!allow.origin_allowed(bad, own), "{bad}");
        }
        assert!(!allow.origin_allowed("http://127.0.0.1:8080", None));
    }

    #[test]
    fn write_requests_check_origin_then_fetch_site() {
        let allow = HostAllowList::new(&[]);
        let headers = |pairs: &[(&'static str, &str)]| {
            let mut h = HeaderMap::new();
            h.insert(header::HOST, "127.0.0.1:8080".parse().unwrap());
            for (k, v) in pairs {
                h.insert(*k, v.parse().unwrap());
            }
            h
        };
        let foreign = headers(&[("origin", "http://127.0.0.1:9999")]);
        assert!(!write_origin_allowed(&allow, &Method::POST, &foreign));
        assert!(!write_origin_allowed(&allow, &Method::DELETE, &foreign));
        assert!(
            write_origin_allowed(&allow, &Method::GET, &foreign),
            "GET 不受限"
        );
        let own = headers(&[("origin", "http://127.0.0.1:8080")]);
        assert!(write_origin_allowed(&allow, &Method::PATCH, &own));
        for (site, ok) in [
            ("same-origin", true),
            ("none", true),
            ("same-site", false),
            ("cross-site", false),
        ] {
            let h = headers(&[("sec-fetch-site", site)]);
            assert_eq!(
                write_origin_allowed(&allow, &Method::POST, &h),
                ok,
                "{site}"
            );
        }
        assert!(
            write_origin_allowed(&allow, &Method::POST, &headers(&[])),
            "脚本（两者都没有）放行"
        );
        // Origin 优先于 Sec-Fetch-Site
        let h = headers(&[
            ("origin", "http://evil.com"),
            ("sec-fetch-site", "same-origin"),
        ]);
        assert!(!write_origin_allowed(&allow, &Method::POST, &h));
    }

    #[test]
    fn sessions_and_cookies() {
        let s = Sessions::new(Duration::from_secs(3600));
        let id = s.create();
        assert_eq!(id.len(), 64);
        assert!(s.touch(&id) && s.alive(&id));
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            format!("a=b; {SESSION_COOKIE}={id}").parse().unwrap(),
        );
        assert_eq!(session_cookie(&h), Some(id.clone()));
        s.remove(&id);
        assert!(!s.touch(&id) && !s.alive(&id));
        assert!(
            constant_time_eq(b"abc", b"abc")
                && !constant_time_eq(b"abc", b"abd")
                && !constant_time_eq(b"a", b"ab")
        );
    }

    #[test]
    fn sessions_expire_when_idle_and_touch_refreshes() {
        // 刷新间隔的总和超过 TTL（证明 touch 确实刷新了计时）；每次间隔离 TTL 留 600 ms 余量，
        // 负载高的机器上 sleep 睡过头也不会误判过期
        let s = Sessions::new(Duration::from_millis(1000));
        let id = s.create();
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(400));
            assert!(s.touch(&id), "TTL 内的请求刷新空闲计时");
        }
        std::thread::sleep(Duration::from_millis(1200));
        assert!(!s.alive(&id));
        assert!(!s.touch(&id), "过期后失效");
        assert!(!s.alive(&id), "过期的会话被删除");
    }
}
