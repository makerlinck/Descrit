//! 出站 HTTP 客户端（基础库，docs/05 §2.1）：不依赖任何内部 crate，不实现端口，由适配器（descrit-ml，之后的
//! descrit-llm）与组合根使用。
//!
//! - TLS 只用 rustls，加密后端为 ring，根证书来自操作系统的信任库（`rustls-platform-verifier`）；只说 HTTP/1.1；
//! - 代理：未设置时与 reqwest 相同（`HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` / `NO_PROXY` 环境变量，以及
//!   Windows / macOS 的系统代理设置）；`"none"` 不用代理；URL 为该代理（`NO_PROXY` 仍然生效）。
//!   `ConfiguredEndpoint` 的 origin 为 loopback、`localhost` 或私网的字面 IP 时总是直接连接；
//! - 出站防护（docs/05 §7）：每个请求带一个策略（[`Policy`]）。`PublicHttps` 只允许 https 与公网地址：字面 IP 与
//!   `localhost` 直接拒绝，域名经自定义解析器解析、过滤掉非公网地址后只连接剩下的地址（防 DNS rebinding）；
//!   `ConfiguredEndpoint` 只允许配置的 origin，仍然拒绝链路本地、组播与未指定地址。重定向至多 5 次，每一跳按同一
//!   策略重新检查。经代理的请求由代理解析目标，只能检查主机名与字面 IP；
//! - 续传下载（[`Client::download`]）：`Range` 续传、长度上限、按块回调进度、可以跨线程设置的取消标记；
//! - 通用请求（[`Client::send`]）：任意方法、请求头与请求体，每个请求的超时与响应体上限（[`Limits`]），
//!   非 2xx 作为响应返回；
//! - 日志与错误信息中的 URL 一律先脱敏（[`redact_url`]：去掉 userinfo、查询串与片段），不含请求头与请求体。
//!
//! 请求在本 crate 自带的 tokio 运行时上执行，接口是阻塞的（调用方在阻塞线程中调用，例如任务的执行线程）。
//! [`Client`] 可以克隆，可以同时在多个线程中调用。

mod client;
mod config;
mod error;
mod guard;
mod redact;
mod request;
mod resolver;
#[cfg(test)]
mod tests;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use client::{Client, Downloaded};
pub use config::{NetConfig, ProxySetting};
pub use error::{NetError, TimeoutPhase};
pub use guard::{Origin, Policy, is_endpoint_ip, is_public_ip};
pub use http::{HeaderMap, HeaderName, HeaderValue, Method, header};
pub use redact::{redact_url, validate_endpoint_base, validate_https_base};
pub use request::{Limits, Request, Response};
