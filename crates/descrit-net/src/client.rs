//! 出站 HTTP 客户端：续传下载与通用请求。

use std::collections::{HashMap, HashSet};
use std::error::Error as StdError;
use std::fmt;
use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use http::header::{CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, HeaderValue, LOCATION, RANGE};
use http::{HeaderMap, Method};
use hyper_util::client::proxy::matcher::Matcher;
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::time::Instant;
use url::Url;

use crate::config::{NetConfig, ProxySetting};
use crate::error::{NetError, TimeoutPhase};
use crate::guard::{Origin, Policy, check_url, is_direct_endpoint, normalize_host};
use crate::redact::redact_url;
use crate::request::{Request, Response, mark_sensitive, strip_sensitive};
use crate::resolver::{
    AddressRule, GuardError, GuardedResolver, Lookup, StaticLookup, SystemLookup,
};

/// 至多跟随的重定向次数。
const MAX_REDIRECTS: usize = 5;
/// 等待网络时检查取消标记的间隔。
const CANCEL_POLL: Duration = Duration::from_millis(25);
/// 每个主机至多保留的空闲连接数。
const MAX_IDLE_PER_HOST: usize = 32;

/// 出站 HTTP 客户端。克隆很便宜（共享连接池与内部运行时），整个进程用一个即可；可以同时在多个线程中调用。
///
/// 内部按策略分开连接池：`PublicHttps` 用的（解析结果只留公网地址）与 `ConfiguredEndpoint` 用的（拒绝链路本地等，
/// 另有一个不经代理的）。分开是为了不让后者建立的连接（例如到内网主机）被前者复用而绕过地址过滤。
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

struct Inner {
    public: reqwest::Client,
    endpoint: reqwest::Client,
    /// `ConfiguredEndpoint` 的 loopback / `localhost` / 私网字面 IP：不经代理
    endpoint_direct: reqwest::Client,
    /// 与 reqwest 相同的代理规则，用于判断某个请求是否经代理；不用代理时为 None
    proxy: Option<Matcher>,
    /// 代理的主机名（已规范化）：解析结果不过滤；也不能作为不经代理的下载目标
    proxy_hosts: HashSet<String>,
    /// 测试客户端：放行 http 与 loopback
    allow_local: bool,
    /// 默认的首字节与读空闲超时
    read_timeout: Duration,
    /// 放在最后：先丢弃连接池，再关闭运行时
    runtime: Runtime,
}

/// 内部的 tokio 运行时。丢弃时不等待（客户端可能在异步上下文中被丢弃，例如服务关闭时）。
struct Runtime(Option<tokio::runtime::Runtime>);

impl Runtime {
    fn get(&self) -> &tokio::runtime::Runtime {
        self.0
            .as_ref()
            .expect("the runtime lives until the client is dropped")
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        if let Some(rt) = self.0.take() {
            rt.shutdown_background();
        }
    }
}

/// 构建方式：正式客户端与测试客户端只在这里不同。
struct Mode {
    allow_local: bool,
    lookup: Option<HashMap<String, Vec<IpAddr>>>,
    /// 显式代理（`ProxySetting::Url`）的 NO_PROXY 列表
    no_proxy: String,
}

/// 一次下载的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Downloaded {
    /// 文件的长度（等于 `expected_len`）
    pub len: u64,
    /// 本次调用经网络下载的字节数（不含续传前已有的部分）
    pub fetched: u64,
    /// 续传的起点：本次调用开始时文件中已有、且被沿用的字节数（服务器不支持 Range 而从头下载时为 0）
    pub resumed_from: u64,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("proxy", &self.inner.proxy.is_some())
            .field("allow_local", &self.inner.allow_local)
            .finish_non_exhaustive()
    }
}

/// 一次请求交换的参数（下载与通用请求共用）。
struct Call<'a> {
    method: Method,
    url: Url,
    headers: HeaderMap,
    body: Vec<u8>,
    policy: &'a Policy,
    first_byte: Duration,
    deadline: Option<Instant>,
    cancel: &'a AtomicBool,
}

impl Client {
    /// 按配置创建客户端。显式代理的 NO_PROXY 列表读环境变量 `NO_PROXY` / `no_proxy`。
    ///
    /// 失败的情况：内部运行时无法启动、操作系统的根证书无法读取（例如 Linux 上没有安装 CA 证书）、代理 URL 不合法。
    pub fn new(config: NetConfig) -> Result<Self, NetError> {
        let no_proxy = std::env::var("NO_PROXY")
            .or_else(|_| std::env::var("no_proxy"))
            .unwrap_or_default();
        Self::build(
            config,
            Mode {
                allow_local: false,
                lookup: None,
                no_proxy,
            },
        )
    }

    /// 测试客户端（只在测试中可用，没有对应的配置项）：可以放行本机的 http 与 loopback 地址，可以注入解析结果；
    /// 显式代理的 NO_PROXY 列表取 `options.no_proxy`，不读环境变量。其余规则与正式客户端相同。
    #[cfg(any(test, feature = "testing"))]
    pub fn for_tests(
        config: NetConfig,
        options: crate::testing::TestOptions,
    ) -> Result<Self, NetError> {
        Self::build(
            config,
            Mode {
                allow_local: options.allow_local_http,
                lookup: options.lookup,
                no_proxy: options.no_proxy,
            },
        )
    }

    fn build(config: NetConfig, mode: Mode) -> Result<Self, NetError> {
        let runtime = Runtime(Some(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("descrit-net")
                .enable_all()
                .build()
                .map_err(|e| NetError::Config(format!("cannot start the HTTP runtime: {e}")))?,
        ));
        let entered = runtime.get().enter();
        let tls = tls_config()?;
        let proxy = proxy_matcher(&config.proxy, &mode.no_proxy);
        let proxy_hosts = proxy_hosts(proxy.as_ref());
        let lookup: Arc<dyn Lookup> = match mode.lookup {
            Some(m) => Arc::new(StaticLookup(m)),
            None => Arc::new(SystemLookup),
        };
        let resolver = |rule| GuardedResolver {
            lookup: lookup.clone(),
            proxy_hosts: proxy_hosts.clone(),
            rule,
        };
        let public = builder(&config, Some(&mode.no_proxy), tls.clone())?
            .dns_resolver(resolver(AddressRule::Public {
                allow_loopback: mode.allow_local,
            }))
            .build()
            .map_err(build_error)?;
        let endpoint = builder(&config, Some(&mode.no_proxy), tls.clone())?
            .dns_resolver(resolver(AddressRule::Endpoint))
            .build()
            .map_err(build_error)?;
        let endpoint_direct = if proxy.is_some() {
            builder(&config, None, tls)?
                .dns_resolver(resolver(AddressRule::Endpoint))
                .build()
                .map_err(build_error)?
        } else {
            endpoint.clone()
        };
        drop(entered);
        Ok(Self {
            inner: Arc::new(Inner {
                public,
                endpoint,
                endpoint_direct,
                proxy,
                proxy_hosts,
                allow_local: mode.allow_local,
                read_timeout: config.read_timeout,
                runtime,
            }),
        })
    }

    /// 这个 URL 在该策略下经哪个代理；直接连接时为 None。返回的代理地址已脱敏，用于日志与诊断。
    pub fn proxy_for(&self, url: &str, policy: &Policy) -> Option<String> {
        let url = Url::parse(url).ok()?;
        if matches!(policy, Policy::ConfiguredEndpoint { .. }) && is_direct_endpoint(&url) {
            return None;
        }
        self.intercept(&url).map(|uri| redact_url(&uri))
    }

    fn intercept(&self, url: &Url) -> Option<String> {
        let uri: http::Uri = url.as_str().parse().ok()?;
        let hit = self.inner.proxy.as_ref()?.intercept(&uri)?;
        Some(hit.uri().to_string())
    }

    /// 下载 `url` 到 `part_path`（阻塞；不要在异步上下文中调用，tokio 会 panic）。
    ///
    /// - `part_path` 已有内容时以 `Range: bytes=<长度>-` 续传：服务器返回 206 时校验 `Content-Range`（起点不对时
    ///   从头重下一次）；返回 200（不支持 Range）时截断重下；返回 416 时截断后不带 Range 重试一次。已有内容比
    ///   `expected_len` 长时先截断；正好等于 `expected_len` 时不发请求；
    /// - 长度超过 `expected_len` 时立即中止（`NetError::TooLarge`，超出的部分不写入），结束时不等于 `expected_len`
    ///   为 `NetError::Length`（没有 `Content-Length` 的响应提前结束时看不出是断线还是内容短了，按连接中断
    ///   `NetError::Connect` 处理，保留已写入的部分以便续传）；
    /// - 每写一块回调一次 `progress`（文件中已有的字节数，含续传前的部分）；开始接收响应体时先回调一次；
    /// - `cancel` 可以从别的线程设置（`Arc<AtomicBool>` 传 `&flag`）：等待连接、响应头与每一块数据时都会检查，
    ///   设置后数十毫秒内返回 `NetError::Cancelled`；
    /// - 首字节与读空闲超时为 `NetConfig::read_timeout`，没有总时长上限；
    /// - 出错时保留已写入的部分（`part_path` 不删除），由调用方决定续传还是丢弃
    ///   （[`NetError::is_content_mismatch`] 时应丢弃）；
    /// - 不计算哈希：续传时前半段不在内存里，由调用方在下载完成后对文件计算。
    pub fn download(
        &self,
        url: &str,
        part_path: &Path,
        expected_len: u64,
        policy: &Policy,
        progress: &mut dyn FnMut(u64),
        cancel: &AtomicBool,
    ) -> Result<Downloaded, NetError> {
        self.inner.runtime.get().block_on(self.fetch(
            url,
            part_path,
            expected_len,
            policy,
            progress,
            cancel,
        ))
    }

    /// 发出一个请求并读完响应体（阻塞；不要在异步上下文中调用）。重定向按策略跟随（至多 5 次，每一跳重新检查）：
    /// 303 以及 301 / 302 上的 POST 改为不带请求体的 GET，307 / 308 原样重发方法与请求体；到另一个 origin 时
    /// 去掉敏感的请求头。非 2xx 作为 [`Response`] 返回，不是错误。
    pub fn send(&self, request: Request) -> Result<Response, NetError> {
        self.inner.runtime.get().block_on(self.send_async(request))
    }

    async fn send_async(&self, request: Request) -> Result<Response, NetError> {
        let Request {
            method,
            url,
            mut headers,
            body,
            policy,
            limits,
            cancel,
        } = request;
        let url = parse_url(&url)?;
        mark_sensitive(&mut headers);
        let never = AtomicBool::new(false);
        let cancel = cancel.as_deref().unwrap_or(&never);
        if cancel.load(Ordering::SeqCst) {
            return Err(NetError::Cancelled);
        }
        let deadline = limits.total.map(|t| Instant::now() + t);
        let (mut resp, final_url) = self
            .exchange(Call {
                method,
                url,
                headers,
                body,
                policy: &policy,
                first_byte: limits.first_byte.unwrap_or(self.inner.read_timeout),
                deadline,
                cancel,
            })
            .await?;
        let shown = redact_url(final_url.as_str());
        let max = limits.max_body;
        if resp.content_length().is_some_and(|len| len > max) {
            return Err(NetError::TooLarge { limit: max });
        }
        let status = resp.status().as_u16();
        let response_headers = resp.headers().clone();
        let mut body = Vec::new();
        let idle = limits.idle.unwrap_or(self.inner.read_timeout);
        read_body(&mut resp, idle, deadline, cancel, &shown, &mut |bytes| {
            if (body.len() + bytes.len()) as u64 > max {
                return Err(NetError::TooLarge { limit: max });
            }
            body.extend_from_slice(bytes);
            Ok(())
        })
        .await?;
        tracing::debug!(url = %shown, status, len = body.len(), "response");
        Ok(Response {
            status,
            headers: response_headers,
            body,
        })
    }

    async fn fetch(
        &self,
        raw: &str,
        part: &Path,
        expected: u64,
        policy: &Policy,
        progress: &mut dyn FnMut(u64),
        cancel: &AtomicBool,
    ) -> Result<Downloaded, NetError> {
        let url = parse_url(raw)?;
        let io_err = |e: std::io::Error| NetError::Io(format!("{}: {e}", part.display()));
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(part)
            .map_err(io_err)?;
        let mut have = file.metadata().map_err(io_err)?.len();
        if have > expected {
            tracing::warn!(path = %part.display(), have, expected, "partial download is longer than expected; restarting");
            file.set_len(0).map_err(io_err)?;
            have = 0;
        }
        if have == expected {
            progress(have);
            return Ok(Downloaded {
                len: have,
                fetched: 0,
                resumed_from: have,
            });
        }
        let mut restarted = false;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(NetError::Cancelled);
            }
            let mut headers = HeaderMap::new();
            if have > 0 {
                let range = HeaderValue::try_from(format!("bytes={have}-"))
                    .expect("a byte range is a valid header value");
                headers.insert(RANGE, range);
            }
            let (mut resp, final_url) = self
                .exchange(Call {
                    method: Method::GET,
                    url: url.clone(),
                    headers,
                    body: Vec::new(),
                    policy,
                    first_byte: self.inner.read_timeout,
                    deadline: None,
                    cancel,
                })
                .await?;
            let shown = redact_url(final_url.as_str());
            match resp.status().as_u16() {
                206 if have > 0 => match check_content_range(resp.headers(), have, expected) {
                    RangeCheck::Ok => {}
                    RangeCheck::TooLarge => return Err(NetError::TooLarge { limit: expected }),
                    RangeCheck::Short(total) => {
                        return Err(NetError::Length {
                            expected,
                            actual: total,
                        });
                    }
                    RangeCheck::Invalid(reason) if !restarted => {
                        tracing::warn!(url = %shown, reason, "invalid Content-Range; downloading from the start");
                        file.set_len(0).map_err(io_err)?;
                        have = 0;
                        restarted = true;
                        continue;
                    }
                    RangeCheck::Invalid(reason) => {
                        return Err(NetError::Connect(format!(
                            "{shown}: invalid Content-Range ({reason})"
                        )));
                    }
                },
                200 => {
                    if have > 0 {
                        tracing::info!(url = %shown, have, "the server does not support Range; downloading from the start");
                        file.set_len(0).map_err(io_err)?;
                        have = 0;
                    }
                }
                416 if have > 0 && !restarted => {
                    tracing::warn!(url = %shown, have, "range not satisfiable; downloading from the start");
                    file.set_len(0).map_err(io_err)?;
                    have = 0;
                    restarted = true;
                    continue;
                }
                status => return Err(NetError::Status { status, url: shown }),
            }
            if resp
                .content_length()
                .is_some_and(|len| have.saturating_add(len) > expected)
            {
                return Err(NetError::TooLarge { limit: expected });
            }
            // 没有 Content-Length、也不是 chunked 的响应以关闭连接表示结束：提前断开与正常结束看不出区别
            let close_delimited = resp.content_length().is_none()
                && !resp
                    .headers()
                    .get(http::header::TRANSFER_ENCODING)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
            let resumed_from = have;
            file.seek(SeekFrom::Start(have)).map_err(io_err)?;
            progress(have);
            let mut fetched = 0;
            read_body(
                &mut resp,
                self.inner.read_timeout,
                None,
                cancel,
                &shown,
                &mut |bytes| {
                    let n = bytes.len() as u64;
                    if have.saturating_add(n) > expected {
                        return Err(NetError::TooLarge { limit: expected });
                    }
                    file.write_all(bytes).map_err(io_err)?;
                    have += n;
                    fetched += n;
                    progress(have);
                    Ok(())
                },
            )
            .await?;
            file.sync_all().map_err(io_err)?;
            if have < expected && close_delimited {
                // 按连接中断处理（不是内容不符）：保留已下载的部分，之后可以续传；内容最终由调用方的哈希核对
                return Err(NetError::Connect(format!(
                    "{shown}: the connection closed after {have} of {expected} bytes \
                     (the response has no Content-Length)"
                )));
            }
            if have != expected {
                return Err(NetError::Length {
                    expected,
                    actual: have,
                });
            }
            tracing::debug!(url = %shown, len = have, fetched, resumed_from, "download complete");
            return Ok(Downloaded {
                len: have,
                fetched,
                resumed_from,
            });
        }
    }

    /// 按策略检查一个 URL（请求本身与重定向的每一跳），选出连接池。返回连接池与是否经代理。
    fn route(&self, url: &Url, policy: &Policy) -> Result<(&reqwest::Client, bool), NetError> {
        check_url(url, policy, self.inner.allow_local)?;
        match policy {
            Policy::PublicHttps => {
                let proxied = self.intercept(url).is_some();
                // 代理的主机名解析结果不过滤：它不能作为不经代理（例如被 NO_PROXY 排除）的下载目标
                if !proxied
                    && url
                        .host_str()
                        .is_some_and(|h| self.inner.proxy_hosts.contains(&normalize_host(h)))
                {
                    return Err(NetError::Blocked(format!(
                        "{}: the proxy host cannot be a direct download target",
                        redact_url(url.as_str())
                    )));
                }
                Ok((&self.inner.public, proxied))
            }
            Policy::ConfiguredEndpoint { .. } => {
                if is_direct_endpoint(url) {
                    Ok((&self.inner.endpoint_direct, false))
                } else {
                    Ok((&self.inner.endpoint, self.intercept(url).is_some()))
                }
            }
        }
    }

    /// 发出请求，手动跟随重定向（至多 `MAX_REDIRECTS` 次，每一跳按同一策略重新检查，其余请求头照常带上）。
    /// 返回最终的响应（尚未读响应体）与它的 URL。
    async fn exchange(&self, call: Call<'_>) -> Result<(reqwest::Response, Url), NetError> {
        let Call {
            mut method,
            mut url,
            mut headers,
            mut body,
            policy,
            first_byte,
            deadline,
            cancel,
        } = call;
        let start = redact_url(url.as_str());
        let mut redirects = 0;
        loop {
            let (client, proxied) = self.route(&url, policy).inspect_err(|e| {
                tracing::warn!(error = %e, "outbound request blocked");
            })?;
            let shown = redact_url(url.as_str());
            let mut request = client
                .request(method.clone(), url.clone())
                .headers(headers.clone());
            if !body.is_empty() {
                request = request.body(body.clone());
            }
            tracing::debug!(%method, url = %shown, range = ?headers.get(RANGE), proxied, "request");
            let resp = tokio::select! {
                biased;
                () = cancelled(cancel) => return Err(NetError::Cancelled),
                () = until(deadline) => return Err(timed_out(TimeoutPhase::Total, &shown)),
                () = tokio::time::sleep(first_byte) => {
                    return Err(timed_out(TimeoutPhase::FirstByte, &shown));
                }
                resp = request.send() => {
                    resp.map_err(|e| map_reqwest(e, &shown, TimeoutPhase::FirstByte))?
                }
            };
            let status = resp.status().as_u16();
            if !matches!(status, 301 | 302 | 303 | 307 | 308) {
                return Ok((resp, url));
            }
            // 没有 Location 的重定向原样返回
            let Some(location) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok()) else {
                return Ok((resp, url));
            };
            let next = url
                .join(location)
                .map_err(|e| NetError::Connect(format!("{shown}: invalid redirect target: {e}")))?;
            if redirects == MAX_REDIRECTS {
                let e = NetError::Blocked(format!("{start}: more than {MAX_REDIRECTS} redirects"));
                tracing::warn!(error = %e, "outbound request blocked");
                return Err(e);
            }
            redirects += 1;
            // 与浏览器相同：303，以及 301 / 302 上的 POST，改为不带请求体的 GET
            if (status == 303 && method != Method::HEAD)
                || (matches!(status, 301 | 302) && method == Method::POST)
            {
                method = Method::GET;
                body.clear();
                headers.remove(CONTENT_TYPE);
                headers.remove(CONTENT_LENGTH);
            }
            if Origin::of(&next) != Origin::of(&url) {
                strip_sensitive(&mut headers);
            }
            tracing::debug!(
                from = %shown,
                to = %redact_url(next.as_str()),
                status,
                "following redirect"
            );
            url = next;
        }
    }
}

fn parse_url(raw: &str) -> Result<Url, NetError> {
    Url::parse(raw).map_err(|e| NetError::Config(format!("invalid URL {}: {e}", redact_url(raw))))
}

/// 读完响应体，每一块交给 `sink`。等待每一块时检查取消标记、读空闲超时与总时长。
async fn read_body(
    resp: &mut reqwest::Response,
    idle: Duration,
    deadline: Option<Instant>,
    cancel: &AtomicBool,
    shown: &str,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), NetError>,
) -> Result<(), NetError> {
    let cancel_wait = cancelled(cancel);
    let total_wait = until(deadline);
    let idle_wait = tokio::time::sleep(idle);
    tokio::pin!(cancel_wait, total_wait, idle_wait);
    loop {
        let chunk = tokio::select! {
            biased;
            () = &mut cancel_wait => return Err(NetError::Cancelled),
            () = &mut total_wait => return Err(timed_out(TimeoutPhase::Total, shown)),
            () = &mut idle_wait => return Err(timed_out(TimeoutPhase::Idle, shown)),
            chunk = resp.chunk() => chunk.map_err(|e| map_reqwest(e, shown, TimeoutPhase::Idle))?,
        };
        let Some(bytes) = chunk else {
            return Ok(());
        };
        sink(&bytes)?;
        idle_wait.as_mut().reset(Instant::now() + idle);
    }
}

/// 等到取消标记被设置。
async fn cancelled(flag: &AtomicBool) {
    while !flag.load(Ordering::SeqCst) {
        tokio::time::sleep(CANCEL_POLL).await;
    }
}

/// 等到截止时间；没有截止时间时永远等待。
async fn until(deadline: Option<Instant>) {
    match deadline {
        Some(d) => tokio::time::sleep_until(d).await,
        None => std::future::pending().await,
    }
}

fn timed_out(phase: TimeoutPhase, shown: &str) -> NetError {
    NetError::Timeout {
        phase,
        url: shown.to_string(),
    }
}

/// rustls + ring，根证书来自操作系统的信任库；只说 HTTP/1.1。
fn tls_config() -> Result<rustls::ClientConfig, NetError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| NetError::Config(format!("TLS: {e}")))?
        .with_platform_verifier()
        .map_err(|e| {
            NetError::Config(format!(
                "TLS: cannot load the system root certificates: {e}"
            ))
        })?
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(tls)
}

/// `no_proxy` 为 None 时不用代理；否则按配置的代理设置（显式代理时以它为 NO_PROXY 列表）。
/// 不设置 reqwest 的读超时：首字节与读空闲超时由本 crate 按请求计时。
fn builder(
    config: &NetConfig,
    no_proxy: Option<&str>,
    tls: rustls::ClientConfig,
) -> Result<reqwest::ClientBuilder, NetError> {
    let builder = reqwest::Client::builder()
        .user_agent(config.user_agent.clone())
        .connect_timeout(config.connect_timeout)
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .http1_only()
        .pool_max_idle_per_host(MAX_IDLE_PER_HOST)
        .tls_backend_preconfigured(tls);
    let Some(no_proxy) = no_proxy else {
        return Ok(builder.no_proxy());
    };
    Ok(match &config.proxy {
        // reqwest 默认即为系统代理（与 Matcher::from_system 相同）
        ProxySetting::System => builder,
        ProxySetting::Disabled => builder.no_proxy(),
        ProxySetting::Url(u) => {
            let proxy = reqwest::Proxy::all(u.as_str())
                .map_err(|e| {
                    NetError::Config(format!(
                        "invalid proxy {}: {}",
                        redact_url(u),
                        e.without_url()
                    ))
                })?
                .no_proxy(reqwest::NoProxy::from_string(no_proxy));
            builder.proxy(proxy)
        }
    })
}

fn build_error(e: reqwest::Error) -> NetError {
    NetError::Config(format!("cannot build the HTTP client: {}", chain(&e)))
}

/// 与 reqwest 的代理规则相同的匹配器（用于判断某个请求是否经代理）。
fn proxy_matcher(setting: &ProxySetting, no_proxy: &str) -> Option<Matcher> {
    match setting {
        ProxySetting::System => Some(Matcher::from_system()),
        ProxySetting::Disabled => None,
        ProxySetting::Url(u) => Some(Matcher::builder().all(u.as_str()).no(no_proxy).build()),
    }
}

/// 代理的主机名（http 与 https 目标各自的代理）。
fn proxy_hosts(matcher: Option<&Matcher>) -> HashSet<String> {
    let Some(matcher) = matcher else {
        return HashSet::new();
    };
    [
        "http://descrit-proxy-probe.invalid/",
        "https://descrit-proxy-probe.invalid/",
    ]
    .iter()
    .filter_map(|probe| matcher.intercept(&probe.parse().ok()?))
    .filter_map(|hit| {
        hit.uri()
            .host()
            .map(|h| normalize_host(h.trim_start_matches('[').trim_end_matches(']')))
    })
    .collect()
}

/// reqwest 的错误 → `NetError`。信息中不含原始 URL（`without_url`），只有脱敏后的地址。
/// `phase` 为发生在哪个阶段的超时（连接超时另行识别）。
fn map_reqwest(e: reqwest::Error, shown: &str, phase: TimeoutPhase) -> NetError {
    if let Some(guard) = find_source::<GuardError>(&e) {
        let e = NetError::Blocked(format!("{shown}: {guard}"));
        tracing::warn!(error = %e, "outbound request blocked");
        return e;
    }
    if let Some(tls) = find_source::<rustls::Error>(&e) {
        return NetError::Tls {
            certificate: matches!(
                tls,
                rustls::Error::InvalidCertificate(_)
                    | rustls::Error::NoCertificatesPresented
                    | rustls::Error::UnsupportedNameType
            ),
            message: format!("{shown}: {tls}"),
        };
    }
    if e.is_timeout() {
        let phase = if e.is_connect() {
            TimeoutPhase::Connect
        } else {
            phase
        };
        return timed_out(phase, shown);
    }
    NetError::Connect(format!("{shown}: {}", chain(&e.without_url())))
}

/// 在错误的来源链中找某个类型。`io::Error` 包着的错误（如 TLS 层的 rustls 错误）也会找到。
fn find_source<'a, T: StdError + 'static>(e: &'a (dyn StdError + 'static)) -> Option<&'a T> {
    let mut current = Some(e);
    while let Some(err) = current {
        if let Some(found) = err.downcast_ref::<T>() {
            return Some(found);
        }
        // io::Error::source() 跳过它包着的错误本身，这里先进入被包着的错误
        current = match err
            .downcast_ref::<std::io::Error>()
            .and_then(|io| io.get_ref())
        {
            Some(inner) => Some(inner as &(dyn StdError + 'static)),
            None => err.source(),
        };
    }
    None
}

/// 错误及其来源，以 `: ` 连接（跳过已包含在前面的重复信息）。
fn chain(e: &(dyn StdError + 'static)) -> String {
    let mut out = e.to_string();
    let mut current = e.source();
    while let Some(err) = current {
        let message = err.to_string();
        if !out.contains(&message) {
            out.push_str(": ");
            out.push_str(&message);
        }
        current = err.source();
    }
    out
}

/// 206 响应的 `Content-Range` 与续传位置、预期长度是否一致。
#[derive(Debug, PartialEq, Eq)]
enum RangeCheck {
    Ok,
    /// 总长度超过预期，或范围越过预期的末尾
    TooLarge,
    /// 总长度不足预期
    Short(u64),
    /// 缺失、无法解析或起点不是续传位置：从头重下
    Invalid(&'static str),
}

fn check_content_range(headers: &HeaderMap, have: u64, expected: u64) -> RangeCheck {
    let Some(value) = headers.get(CONTENT_RANGE).and_then(|v| v.to_str().ok()) else {
        return RangeCheck::Invalid("missing");
    };
    let Some((start, end, total)) = parse_content_range(value) else {
        return RangeCheck::Invalid("unparsable");
    };
    if start != have {
        return RangeCheck::Invalid("the range does not start at the partial length");
    }
    match total {
        Some(t) if t > expected => return RangeCheck::TooLarge,
        Some(t) if t < expected => return RangeCheck::Short(t),
        _ => {}
    }
    if end >= expected {
        return RangeCheck::TooLarge;
    }
    RangeCheck::Ok
}

/// `bytes <start>-<end>/<total>`（total 可以是 `*`）。
pub(crate) fn parse_content_range(value: &str) -> Option<(u64, u64, Option<u64>)> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, end) = range.trim().split_once('-')?;
    let start: u64 = start.trim().parse().ok()?;
    let end: u64 = end.trim().parse().ok()?;
    if end < start {
        return None;
    }
    let total = match total.trim() {
        "*" => None,
        t => Some(t.parse::<u64>().ok()?),
    };
    if total.is_some_and(|t| end >= t) {
        return None;
    }
    Some((start, end, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_range_parsing() {
        assert_eq!(
            parse_content_range("bytes 100-199/200"),
            Some((100, 199, Some(200)))
        );
        assert_eq!(parse_content_range("bytes 0-0/*"), Some((0, 0, None)));
        assert_eq!(
            parse_content_range(" bytes 5-9/10 "),
            Some((5, 9, Some(10)))
        );
        for bad in [
            "",
            "bytes */200",
            "bytes=0-9/10",
            "items 0-9/10",
            "bytes 9-0/10",
            "bytes 0-10/10",
            "bytes 0-9",
            "bytes a-9/10",
            "bytes 0-9/x",
        ] {
            assert_eq!(parse_content_range(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn content_range_checks() {
        let check = |v: Option<&str>, have, expected| {
            let mut h = HeaderMap::new();
            if let Some(v) = v {
                h.insert(CONTENT_RANGE, HeaderValue::from_str(v).unwrap());
            }
            check_content_range(&h, have, expected)
        };
        assert_eq!(check(Some("bytes 10-99/100"), 10, 100), RangeCheck::Ok);
        assert_eq!(check(Some("bytes 10-99/*"), 10, 100), RangeCheck::Ok);
        // 范围没到末尾：结束时按长度不足处理
        assert_eq!(check(Some("bytes 10-49/*"), 10, 100), RangeCheck::Ok);
        assert_eq!(
            check(Some("bytes 10-149/150"), 10, 100),
            RangeCheck::TooLarge
        );
        assert_eq!(check(Some("bytes 10-100/*"), 10, 100), RangeCheck::TooLarge);
        assert_eq!(
            check(Some("bytes 10-79/80"), 10, 100),
            RangeCheck::Short(80)
        );
        assert!(matches!(check(None, 10, 100), RangeCheck::Invalid(_)));
        assert!(matches!(
            check(Some("bytes 0-99/100"), 10, 100),
            RangeCheck::Invalid(_)
        ));
        assert!(matches!(
            check(Some("garbage"), 10, 100),
            RangeCheck::Invalid(_)
        ));
    }

    #[test]
    fn proxy_matching() {
        let m = proxy_matcher(
            &ProxySetting::Url("http://user:secret@Proxy.Corp:3128".into()),
            "internal.example, 10.0.0.0/8",
        )
        .unwrap();
        assert_eq!(
            proxy_hosts(Some(&m)),
            HashSet::from(["proxy.corp".to_string()])
        );
        let uri = |s: &str| s.parse::<http::Uri>().unwrap();
        assert!(m.intercept(&uri("https://huggingface.co/x")).is_some());
        assert!(m.intercept(&uri("https://a.internal.example/x")).is_none());
        assert!(m.intercept(&uri("http://10.1.2.3/x")).is_none());
        assert!(proxy_matcher(&ProxySetting::Disabled, "").is_none());
        assert!(proxy_hosts(None).is_empty());
    }

    #[test]
    fn finds_errors_wrapped_in_io_errors() {
        let tls = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        let io = std::io::Error::new(std::io::ErrorKind::InvalidData, tls.clone());
        assert_eq!(find_source::<rustls::Error>(&io), Some(&tls));
        let plain = std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "refused");
        assert_eq!(find_source::<rustls::Error>(&plain), None);
    }
}
