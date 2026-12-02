//! 测试与联调用的 mock 服务器（特性 `mock`）。
//!
//! 两个服务器，都只监听 127.0.0.1（端口为 0 时随机），在自己的 tokio 运行时中运行，drop 时立即关闭
//! （不等待挂起的请求）。客户端按生产路径访问它们（`ConfiguredEndpoint`，不需要 descrit-net 的测试特性）。
//!
//! - [`MockLlm`]：OpenAI 兼容（`/chat/completions`、`/models`）与 Anthropic（`/v1/messages`、`/v1/models`，
//!   分页）两种协议，并校验请求的形态；回复的内容按模型名（[`LlmBehavior`]）与第一张图片左上角像素的颜色
//!   （[`LlmScenario`]）选择；
//! - [`MockRegion`]：区域协议 `descrit.region.v1` 的 `/info` 与 `/locate`；提供方级的行为按 base_url 的路径前缀
//!   （[`RegionBehavior`]）选择，单张图片的场景按颜色（[`RegionScenario`]）选择。
//!
//! 每个服务器记录收到的请求（[`MockStats`]）：方法、路径、请求头、请求体与响应的状态，以及形态不对的请求的
//! 原因（这些请求得到 400）。请求头原样记录（含鉴权头），只供测试断言；mock 自己不写日志。
//!
//! 场景的颜色取自一组相距很远的纯色（每个通道 32、96、160、224 的组合，去掉灰色），按最近的颜色匹配，
//! 距离超过 30 时为默认场景：纯色图经 JPEG 压缩后颜色仍然稳定，并发的请求也不会串。灰色
//! （[`DEFAULT_COLOR`]）与真实的照片得到默认场景。

mod llm;
mod region;
mod scenario;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::Response;

pub use llm::{LlmBehavior, MOCK_REASONING, MockLlm, MockLlmOptions};
pub use region::{
    MOCK_REGION_MODEL, MOCK_REGION_REVISION, MockRegion, MockRegionOptions, RegionBehavior,
};
pub use scenario::{DEFAULT_COLOR, LlmScenario, RegionScenario, solid_image};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// mock 收到的一个请求。
#[derive(Clone, Debug)]
pub struct RecordedCall {
    pub method: String,
    /// 路径（不含查询串）
    pub path: String,
    pub query: Option<String>,
    /// 请求头（名称小写，值按 UTF-8 宽容地解码），按收到的顺序
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// 响应的状态；还没有响应（如挂起的请求）时为 None
    pub status: Option<u16>,
}

impl RecordedCall {
    /// 请求头的值（名称不区分大小写；有多个时取第一个）。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// 请求体按 JSON 解析。
    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

/// 一个 mock 服务器的统计：收到的请求、形态错误与同时处理的请求数。
#[derive(Debug, Default)]
pub struct MockStats {
    calls: Mutex<Vec<RecordedCall>>,
    shape_errors: Mutex<Vec<String>>,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
}

impl MockStats {
    /// 全部请求，按到达的顺序。
    pub fn calls(&self) -> Vec<RecordedCall> {
        lock(&self.calls).clone()
    }

    /// 路径等于 `path` 的请求。
    pub fn calls_to(&self, path: &str) -> Vec<RecordedCall> {
        lock(&self.calls)
            .iter()
            .filter(|c| c.path == path)
            .cloned()
            .collect()
    }

    /// 路径等于 `path` 的请求数。
    pub fn count(&self, path: &str) -> usize {
        lock(&self.calls).iter().filter(|c| c.path == path).count()
    }

    /// 请求的总数。
    pub fn total(&self) -> usize {
        lock(&self.calls).len()
    }

    /// 形态不对的请求的原因（这些请求得到 400），按到达的顺序。
    pub fn shape_errors(&self) -> Vec<String> {
        lock(&self.shape_errors).clone()
    }

    /// 正在处理的请求数。
    pub fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::SeqCst)
    }

    /// 同时处理的请求数的最大值。
    pub fn max_in_flight(&self) -> usize {
        self.max_in_flight.load(Ordering::SeqCst)
    }

    /// 清空记录（正在处理的请求数不变）。
    pub fn reset(&self) {
        lock(&self.calls).clear();
        lock(&self.shape_errors).clear();
        self.max_in_flight
            .store(self.in_flight.load(Ordering::SeqCst), Ordering::SeqCst);
    }

    fn begin(self: &Arc<Self>, call: RecordedCall) -> InFlight {
        let index = {
            let mut calls = lock(&self.calls);
            calls.push(call);
            calls.len() - 1
        };
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(now, Ordering::SeqCst);
        InFlight {
            stats: self.clone(),
            index,
        }
    }

    fn shape_error(&self, reason: String) {
        lock(&self.shape_errors).push(reason);
    }
}

/// 一个正在处理的请求：drop 时（含客户端断开、处理被取消）减少计数。
struct InFlight {
    stats: Arc<MockStats>,
    index: usize,
}

impl InFlight {
    fn done(&self, status: u16) {
        if let Some(c) = lock(&self.stats.calls).get_mut(self.index) {
            c.status = Some(status);
        }
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.stats.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

fn record(
    method: &axum::http::Method,
    uri: &axum::http::Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> RecordedCall {
    RecordedCall {
        method: method.to_string(),
        path: uri.path().to_string(),
        query: uri.query().map(str::to_string),
        headers: headers
            .iter()
            .map(|(n, v)| {
                (
                    n.as_str().to_string(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect(),
        body: body.to_vec(),
        status: None,
    }
}

/// 在自己的运行时中运行的 HTTP 服务器。
struct Server {
    runtime: Option<tokio::runtime::Runtime>,
    addr: SocketAddr,
}

impl Server {
    fn start(port: u16, router: axum::Router) -> std::io::Result<Self> {
        let listener = std::net::TcpListener::bind(("127.0.0.1", port))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("descrit-mock")
            .enable_all()
            .build()?;
        let listener = {
            let _entered = runtime.enter();
            tokio::net::TcpListener::from_std(listener)?
        };
        runtime.spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(Self {
            runtime: Some(runtime),
            addr,
        })
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_background();
        }
    }
}

/// 一个响应（默认 `content-type: application/json`）。
fn respond(status: u16, headers: &[(&str, String)], body: impl Into<Vec<u8>>) -> Response {
    let mut r = Response::new(Body::from(body.into()));
    *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    for (name, value) in headers {
        if let (Ok(n), Ok(v)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            r.headers_mut().insert(n, v);
        }
    }
    r
}

/// 标准 base64 的 JPEG：左上角像素的颜色与尺寸。
fn jpeg_top_left(data: &str) -> Result<([u8; 3], (u32, u32)), String> {
    use base64::Engine;
    use image::GenericImageView;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| format!("image data is not standard padded base64: {e}"))?;
    let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
        .map_err(|e| format!("image data is not a JPEG: {e}"))?;
    let p = img.get_pixel(0, 0).0;
    Ok(([p[0], p[1], p[2]], img.dimensions()))
}

/// JSON 错误响应（OpenAI 与 Anthropic 的错误形状都是 `{"error": {"type", "message"}}`）。
fn error(status: u16, kind: &str, message: &str, headers: &[(&str, String)]) -> Response {
    let body = serde_json::json!({
        "type": "error",
        "error": {"type": kind, "message": message},
    });
    respond(status, headers, body.to_string())
}
