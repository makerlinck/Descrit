//! 客户端配置：代理、超时与 User-Agent。

use std::fmt;
use std::time::Duration;

use url::Url;

use crate::redact::redact_url;

/// 代理设置（配置文件 `[net] proxy`）。
#[derive(Clone, PartialEq, Eq)]
pub enum ProxySetting {
    /// 未设置：环境变量 `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` / `NO_PROXY`（大小写均可），没有时读取系统代理
    /// 设置（Windows 注册表、macOS 系统配置）
    System,
    /// `"none"`：不用代理，也忽略上述环境变量
    Disabled,
    /// 该代理（`http://`、`https://`、`socks5://` 或 `socks5h://`，可以带 userinfo）；`NO_PROXY` 环境变量仍然生效。
    /// `socks5` 在本机解析目标（经本 crate 的解析器，按策略过滤地址），`socks5h` 由代理解析（同 http 代理）
    Url(String),
}

impl ProxySetting {
    /// 解析配置值：不设置为 [`ProxySetting::System`]，`"none"`（不区分大小写）为 [`ProxySetting::Disabled`]，
    /// 其余必须是 http、https、socks5 或 socks5h 的代理 URL（只有协议、主机与端口，可以带 userinfo）。
    /// 错误信息中的 URL 已脱敏。
    pub fn parse(value: Option<&str>) -> Result<Self, String> {
        let Some(raw) = value.map(str::trim) else {
            return Ok(Self::System);
        };
        if raw.eq_ignore_ascii_case("none") {
            return Ok(Self::Disabled);
        }
        if raw.is_empty() {
            return Err("proxy must be a URL or \"none\"".into());
        }
        let shown = redact_url(raw);
        let url = Url::parse(raw).map_err(|e| format!("invalid proxy URL {shown}: {e}"))?;
        if !matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h") {
            return Err(format!(
                "proxy {shown} must use http://, https://, socks5:// or socks5h:// (got {}://)",
                url.scheme()
            ));
        }
        if url.host_str().is_none_or(str::is_empty) {
            return Err(format!("proxy {shown} has no host"));
        }
        if !matches!(url.path(), "" | "/") || url.query().is_some() || url.fragment().is_some() {
            return Err(format!(
                "proxy {shown} must only contain a scheme, a host and a port"
            ));
        }
        Ok(Self::Url(raw.to_string()))
    }
}

/// 不输出代理 URL 中的凭据。
impl fmt::Debug for ProxySetting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::System => f.write_str("System"),
            Self::Disabled => f.write_str("Disabled"),
            Self::Url(u) => f.debug_tuple("Url").field(&redact_url(u)).finish(),
        }
    }
}

/// 出站 HTTP 客户端的配置。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetConfig {
    pub proxy: ProxySetting,
    /// 建立连接（含 TLS 握手）的超时
    pub connect_timeout: Duration,
    /// 读空闲超时：两次读到数据之间的最长间隔。没有总时长上限，大文件靠它判断连接卡死
    pub read_timeout: Duration,
    /// 如 `Descrit/0.2.0`
    pub user_agent: String,
}

impl NetConfig {
    /// 默认的连接超时：15 秒。
    pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
    /// 默认的读空闲超时：60 秒。
    pub const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(60);

    /// 系统代理、默认超时与给定的 User-Agent。
    pub fn new(user_agent: impl Into<String>) -> Self {
        Self {
            proxy: ProxySetting::System,
            connect_timeout: Self::DEFAULT_CONNECT_TIMEOUT,
            read_timeout: Self::DEFAULT_READ_TIMEOUT,
            user_agent: user_agent.into(),
        }
    }
}
