//! 远程推理的适配器：实现 descrit-app 的 [`LlmClient`]（OpenAI 兼容的 Chat Completions 与 Anthropic
//! Messages API）与 [`RegionClient`]（区域提供方协议 `descrit.region.v1`）。
//!
//! - 出站 HTTP 只经 descrit-net，按 `Policy::ConfiguredEndpoint` 访问配置的 base_url（可以是 http、loopback、
//!   私网；不跟随跨 origin 的重定向）；
//! - 传输重试、失败的分类、Retry-After 与取消见 `transport.rs` 的说明；每个提供方的并发上限
//!   （`Limiter`，先进先出）由 LLM 与区域客户端共用一张信号量表；图像的编码见 [`image`]；
//! - 凭据的明文只在注入请求头时取出（`Authorization` / `x-api-key`，descrit-net 把它们标记为敏感）。
//!   错误信息中的上游摘录把明文替换为 `***`；日志只记录操作名、脱敏的 URL、状态、尝试次数与耗时，
//!   不记录请求头、请求体与响应体；
//! - 在本地拒绝、没有发出请求的失败（图像无法编码、system 或 assistant 消息中有图像）为 `Rejected`，
//!   凭据含有不能放进请求头的字符为 `Auth`，两者的 status 都是 0。
//!
//! 组装：[`RemoteClients::new`] 用一个 descrit-net 客户端创建两个客户端。特性 `mock` 提供测试与联调用的
//! mock 服务器（`mock` 模块，`examples/mock-llm.rs`、`examples/mock-region.rs`）。

mod anthropic;
pub mod image;
mod limiter;
mod llm;
#[cfg(feature = "mock")]
pub mod mock;
mod openai;
mod record;
mod region;
mod transport;

use std::sync::Arc;

use descrit_app::{LlmClient, RegionClient};

pub use anthropic::ANTHROPIC_VERSION;
pub use llm::MAX_MODELS;
pub use transport::{BACKOFF, MAX_RESPONSE_BYTES, MAX_RETRY_AFTER, Sleeper, ThreadSleeper};

use crate::llm::HttpLlmClient;
use crate::region::HttpRegionClient;
use crate::transport::Transport;

/// LLM 与区域两个客户端（共用 descrit-net 客户端、退避的等待与信号量表）。
#[derive(Clone)]
pub struct RemoteClients {
    pub llm: Arc<dyn LlmClient>,
    pub region: Arc<dyn RegionClient>,
}

impl RemoteClients {
    /// 生产用：退避真正等待。
    pub fn new(net: descrit_net::Client) -> Self {
        Self::with_sleeper(net, Arc::new(ThreadSleeper))
    }

    /// 注入退避的等待（测试用它断言等待的时长而不真正等待）。
    pub fn with_sleeper(net: descrit_net::Client, sleeper: Arc<dyn Sleeper>) -> Self {
        let transport = Arc::new(Transport::new(net, sleeper));
        Self {
            llm: Arc::new(HttpLlmClient {
                transport: transport.clone(),
            }),
            region: Arc::new(HttpRegionClient { transport }),
        }
    }
}
