//! 测试辅助（特性 `testing`，以及本 crate 自己的测试）：测试客户端的选项与本地 HTTP/1.1 测试服务器。
//!
//! 这里的放行只能经 Rust API 打开（[`crate::Client::for_tests`]），没有对应的配置项。

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// 别的 crate 的测试用的 reqwest 客户端构造器（只连本机的 http 服务）。
///
/// 工作区中的 reqwest 只有一份：本 crate 打开的 `rustls-no-provider` 经 Cargo 的特性合并也作用于测试用的
/// reqwest，这时 `reqwest::Client::new()` 找不到加密后端会 panic。这里预先构造 ring 的 rustls 配置
/// （`tls_backend_preconfigured`），不改进程全局的默认加密后端。信任库为空：只用于 http，https 请求总是失败。
pub fn reqwest_client_builder() -> reqwest::ClientBuilder {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("ring supports the default protocol versions")
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
    reqwest::Client::builder().tls_backend_preconfigured(tls)
}

/// 测试客户端的选项（[`crate::Client::for_tests`]）。
#[derive(Clone, Debug, Default)]
pub struct TestOptions {
    /// `PublicHttps` 也放行 http 与 loopback（字面 IP、`localhost`、解析到 loopback 的名称）；
    /// 私网等其它非公网地址仍然拒绝
    pub allow_local_http: bool,
    /// 注入的解析结果（主机名 → 地址）。给出时代替操作系统的解析，没有列出的名称解析失败
    pub lookup: Option<HashMap<String, Vec<IpAddr>>>,
    /// 显式代理（`ProxySetting::Url`）的 NO_PROXY 列表（测试客户端不读环境变量）
    pub no_proxy: String,
}

/// 测试服务器的一条路由（按请求路径匹配，不含查询串）。
#[derive(Clone, Debug)]
pub enum Route {
    /// 支持单个 `Range: bytes=N-` / `bytes=N-M`（起点越界时 416）
    File(Vec<u8>),
    /// 忽略 Range，总是 200 与全部内容
    NoRange(Vec<u8>),
    /// 该状态码，空响应体
    Status(u16),
    /// 302 到给定地址（绝对或相对）
    Redirect(String),
    /// 给定的重定向状态（301 / 302 / 303 / 307 / 308）到给定地址
    RedirectStatus { status: u16, location: String },
    /// 200，响应体为请求体
    Echo,
    /// 同 `File`，但发到第 `after` 个字节（按整个文件的偏移）就关闭连接，`Content-Length` 仍是完整长度
    Truncate { body: Vec<u8>, after: usize },
    /// 同 `File`，但每发 `chunk` 字节等待 `delay`
    Slow {
        body: Vec<u8>,
        chunk: usize,
        delay: Duration,
    },
    /// 带 Range 的请求返回 206，但 `Content-Range` 的起点比请求的多 1；不带 Range 时 200 与全部内容
    WrongContentRange(Vec<u8>),
    /// 200，不带 `Content-Length`（以关闭连接表示结束）
    Unsized(Vec<u8>),
    /// 读完请求后一直不响应（直到服务器关闭或 30 秒后）
    Hang,
}

/// 收到的一个请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// 请求行中的目标（经代理的 http 请求为绝对形式 `http://host/path`）
    pub target: String,
    /// 路由用的路径（不含协议、主机与查询串）
    pub path: String,
    /// `Range` 请求头
    pub range: Option<String>,
    /// 请求方法
    pub method: String,
    /// 全部请求头（名称为小写），按收到的顺序
    pub headers: Vec<(String, String)>,
    /// 请求体（按 `Content-Length` 读取）
    pub body: Vec<u8>,
}

impl Request {
    /// 某个请求头（名称不区分大小写）的第一个值。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Default)]
struct State {
    routes: Mutex<HashMap<String, Route>>,
    requests: Mutex<Vec<Request>>,
}

/// 本地 HTTP/1.1 测试服务器：监听 `127.0.0.1` 的随机端口，每个连接一个线程，每个响应之后关闭连接。
/// 丢弃时停止接受连接。
pub struct TestServer {
    addr: SocketAddr,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TestServer {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the test server");
        let addr = listener.local_addr().expect("test server address");
        let state = Arc::new(State::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (s, st) = (state.clone(), stop.clone());
        thread::spawn(move || {
            for conn in listener.incoming() {
                if st.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(conn) = conn else { continue };
                let (s, st) = (s.clone(), st.clone());
                thread::spawn(move || {
                    let _ = handle(conn, &s, &st);
                });
            }
        });
        Self { addr, state, stop }
    }

    /// `http://127.0.0.1:<port>`
    pub fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// `http://127.0.0.1:<port><path>`（`path` 以 `/` 开头）
    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base())
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// 设置（或替换）一条路由。
    pub fn route(&self, path: &str, route: Route) {
        lock(&self.state.routes).insert(path.to_string(), route);
    }

    /// 至今收到的请求，按到达顺序。
    pub fn requests(&self) -> Vec<Request> {
        lock(&self.state.requests).clone()
    }

    pub fn clear_requests(&self) {
        lock(&self.state.requests).clear();
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // 唤醒阻塞在 accept 上的线程
        let _ = TcpStream::connect(self.addr);
    }
}

fn handle(stream: TcpStream, state: &State, stop: &AtomicBool) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut words = line.split_whitespace();
    let method = words.next().unwrap_or("GET").to_string();
    let target = words.next().unwrap_or("/").to_string();
    let mut headers = Vec::new();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header == "\r\n" || header == "\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let find = |name: &str| {
        headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
    };
    let range = find("range");
    let len: usize = find("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; len];
    reader.read_exact(&mut body)?;
    let path = route_path(&target);
    lock(&state.requests).push(Request {
        target: target.clone(),
        path: path.clone(),
        range: range.clone(),
        method,
        headers,
        body: body.clone(),
    });
    let route = lock(&state.routes).get(&path).cloned();
    let mut out = stream;
    match route {
        None => head(&mut out, 404, &[], Some(0)),
        Some(Route::Status(code)) => head(&mut out, code, &[], Some(0)),
        Some(Route::Redirect(location)) => {
            head(&mut out, 302, &[("Location", location.as_str())], Some(0))
        }
        Some(Route::RedirectStatus { status, location }) => head(
            &mut out,
            status,
            &[("Location", location.as_str())],
            Some(0),
        ),
        Some(Route::Echo) => {
            head(&mut out, 200, &[], Some(body.len()))?;
            out.write_all(&body)
        }
        Some(Route::File(body)) => serve(&mut out, &body, range.as_deref(), body.len(), None),
        Some(Route::NoRange(body)) => serve(&mut out, &body, None, body.len(), None),
        Some(Route::Truncate { body, after }) => {
            serve(&mut out, &body, range.as_deref(), after, None)
        }
        Some(Route::Slow { body, chunk, delay }) => serve(
            &mut out,
            &body,
            range.as_deref(),
            body.len(),
            Some((chunk.max(1), delay)),
        ),
        Some(Route::WrongContentRange(body)) => match range.as_deref().and_then(parse_range) {
            Some((start, _)) if start < body.len() => {
                let cr = format!("bytes {}-{}/{}", start + 1, body.len() - 1, body.len());
                head(
                    &mut out,
                    206,
                    &[("Content-Range", cr.as_str())],
                    Some(body.len() - start - 1),
                )?;
                out.write_all(&body[start + 1..])
            }
            _ => serve(&mut out, &body, None, body.len(), None),
        },
        Some(Route::Unsized(body)) => {
            head(&mut out, 200, &[], None)?;
            out.write_all(&body)
        }
        Some(Route::Hang) => {
            let until = Instant::now() + Duration::from_secs(30);
            while Instant::now() < until && !stop.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(20));
            }
            Ok(())
        }
    }
}

/// 绝对形式的目标去掉协议与主机；去掉查询串。
fn route_path(target: &str) -> String {
    let path = match target.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or("/", |i| &rest[i..]),
        None => target,
    };
    path.split(['?', '#']).next().unwrap_or("/").to_string()
}

/// `bytes=N-` 或 `bytes=N-M` → (N, M 或 None)
fn parse_range(value: &str) -> Option<(usize, Option<usize>)> {
    let (start, end) = value.trim().strip_prefix("bytes=")?.split_once('-')?;
    let start = start.trim().parse().ok()?;
    let end = match end.trim() {
        "" => None,
        e => Some(e.parse().ok()?),
    };
    Some((start, end))
}

fn head(
    out: &mut TcpStream,
    status: u16,
    headers: &[(&str, &str)],
    len: Option<usize>,
) -> io::Result<()> {
    let mut text = format!("HTTP/1.1 {status} Test\r\nConnection: close\r\n");
    if let Some(len) = len {
        text.push_str(&format!("Content-Length: {len}\r\n"));
    }
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    text.push_str("\r\n");
    out.write_all(text.as_bytes())
}

/// 发送 `body`（有 Range 时为其中的一段）。`stop_at` 为按整个文件的偏移：发到这里就关闭连接；
/// `pace` 为每块的大小与间隔。
fn serve(
    out: &mut TcpStream,
    body: &[u8],
    range: Option<&str>,
    stop_at: usize,
    pace: Option<(usize, Duration)>,
) -> io::Result<()> {
    let total = body.len();
    let (start, end) = match range.and_then(parse_range) {
        Some((start, _)) if start >= total => {
            let cr = format!("bytes */{total}");
            return head(out, 416, &[("Content-Range", cr.as_str())], Some(0));
        }
        Some((start, end)) => {
            let end = end.map_or(total - 1, |e| e.min(total - 1));
            let cr = format!("bytes {start}-{end}/{total}");
            head(
                out,
                206,
                &[("Content-Range", cr.as_str())],
                Some(end + 1 - start),
            )?;
            (start, end + 1)
        }
        None => {
            head(out, 200, &[], Some(total))?;
            (0, total)
        }
    };
    let stop = stop_at.clamp(start, end);
    match pace {
        None => out.write_all(&body[start..stop])?,
        Some((chunk, delay)) => {
            for piece in body[start..stop].chunks(chunk) {
                out.write_all(piece)?;
                out.flush()?;
                thread::sleep(delay);
            }
        }
    }
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_targets_and_ranges() {
        assert_eq!(route_path("/a/b?x=1"), "/a/b");
        assert_eq!(route_path("http://files.test:8080/a/b?sig=1"), "/a/b");
        assert_eq!(route_path("http://files.test"), "/");
        assert_eq!(parse_range("bytes=10-"), Some((10, None)));
        assert_eq!(parse_range("bytes=10-19"), Some((10, Some(19))));
        assert_eq!(parse_range("items=1-"), None);
    }
}
