//! 日志与错误信息中的 URL 脱敏，以及配置中的根地址的校验。

use std::net::IpAddr;

use url::{Host, Url};

use crate::guard::{Policy, check_url, is_endpoint_ip};

/// 记录 URL 前先脱敏：去掉 userinfo、查询串与片段（例如 CDN 重定向地址中的签名参数）。无法解析时返回
/// `<invalid URL>`，不原样输出。
pub fn redact_url(raw: &str) -> String {
    match Url::parse(raw) {
        Ok(mut url) => {
            // 不能带 userinfo 的 URL（如 data:）设置失败，本来也没有 userinfo
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            url.to_string()
        }
        Err(_) => "<invalid URL>".to_string(),
    }
}

/// 校验下载来源的根地址（配置 `[fetch]` 的 `nuget_sources`、`huggingface_endpoints`）：必须是 https，有主机，
/// 不带 userinfo、查询串与片段；与下载时的 `PublicHttps` 一致，主机不能是字面 IP 或 `localhost`（否则启动时就
/// 能知道它一定会被拦截）。解析到内网地址的域名在这里看不出来，下载时被拦截。返回去掉末尾 `/` 的地址，供拼接
/// 路径。错误信息中的地址已脱敏。
pub fn validate_https_base(raw: &str) -> Result<String, String> {
    validate_base(raw, false)
}

/// 校验用户配置的服务端点的根地址（如 LLM 服务）：http 或 https，有主机，不带 userinfo、查询串与片段；
/// 字面 IP 不能是 `ConfiguredEndpoint` 拒绝的地址（链路本地、组播、未指定与保留地址，见 [`crate::is_endpoint_ip`]）。
/// 返回去掉末尾 `/` 的地址。错误信息中的地址已脱敏。
pub fn validate_endpoint_base(raw: &str) -> Result<String, String> {
    validate_base(raw, true)
}

fn validate_base(raw: &str, allow_http: bool) -> Result<String, String> {
    let trimmed = raw.trim();
    let shown = redact_url(trimmed);
    let url = Url::parse(trimmed).map_err(|e| format!("invalid URL {shown}: {e}"))?;
    match url.scheme() {
        "https" => {}
        "http" if allow_http => {}
        _ if allow_http => return Err(format!("{shown} must use http:// or https://")),
        _ => return Err(format!("{shown} must use https://")),
    }
    let ip = match url.host() {
        None => return Err(format!("{shown} has no host")),
        Some(Host::Domain("")) => return Err(format!("{shown} has no host")),
        Some(Host::Domain(_)) => None,
        Some(Host::Ipv4(ip)) => Some(IpAddr::V4(ip)),
        Some(Host::Ipv6(ip)) => Some(IpAddr::V6(ip)),
    };
    if allow_http && ip.is_some_and(|ip| !is_endpoint_ip(ip)) {
        return Err(format!(
            "{shown}: link-local, multicast, unspecified and reserved addresses are not allowed"
        ));
    }
    if !allow_http && let Err(e) = check_url(&url, &Policy::PublicHttps, false) {
        return Err(format!(
            "{e} (download sources must be public host names; internal mirrors can only be used through a proxy)"
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(format!("{shown} must not contain credentials"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(format!("{shown} must not contain a query or a fragment"));
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}
