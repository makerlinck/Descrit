//! 出站防护（docs/05 §7）：请求的策略、URL 检查与地址的判断。

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use url::{Host, Url};

use crate::error::NetError;
use crate::redact::redact_url;

/// 每个请求带的出站策略。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Policy {
    /// 下载公开内容：只允许 https；目标主机为字面 IP 或 `localhost` 时拒绝；域名的解析结果过滤掉非公网地址
    /// （loopback、私网、链路本地、CGNAT、唯一本地、组播、未指定、IPv4 映射的 IPv6 等，见 [`is_public_ip`]），
    /// 连接只用过滤后的地址；重定向至多 5 次，每一跳按同一策略重新检查。
    PublicHttps,
    /// 用户配置的服务端点（如本地或内网的 LLM 服务）：只允许这个 origin（可以是 http、loopback、私网），
    /// 不跟随跨 origin 的重定向。仍然拒绝链路本地（含云服务的元数据地址 `169.254.169.254`）、组播、未指定与保留地址
    /// （字面 IP 与解析结果都检查，见 [`is_endpoint_ip`]）。
    ///
    /// 代理：origin 为 loopback、`localhost` 或私网的字面 IP 时直接连接，其余按代理规则（含 `NO_PROXY`）。
    ConfiguredEndpoint { origin: Origin },
}

/// URL 的 origin：协议、主机与端口（缺省端口按协议补全）。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Origin {
    scheme: String,
    host: String,
    port: u16,
}

impl Origin {
    /// 取 URL 的 origin（只支持 http 与 https）。
    pub fn parse(url: &str) -> Result<Self, String> {
        let parsed =
            Url::parse(url).map_err(|e| format!("invalid URL {}: {e}", redact_url(url)))?;
        Self::of(&parsed).ok_or_else(|| {
            format!(
                "{} has no http(s) origin (scheme, host and port)",
                redact_url(url)
            )
        })
    }

    pub(crate) fn of(url: &Url) -> Option<Self> {
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        Some(Self {
            scheme: url.scheme().to_string(),
            host: normalize_host(url.host_str()?),
            port: url.port_or_known_default()?,
        })
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://{}:{}", self.scheme, self.host, self.port)
    }
}

/// 比较与查表用的主机名：小写，去掉末尾的 `.`。
pub(crate) fn normalize_host(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// 公网地址：不属于下列任何一类。
///
/// - IPv4：`0.0.0.0/8`（含未指定）、loopback `127/8`、私网 `10/8`、`172.16/12`、`192.168/16`、链路本地
///   `169.254/16`、CGNAT `100.64/10`、IETF 协议分配 `192.0.0.0/24`、组播 `224/4`、保留 `240/4`（含广播）；
/// - IPv6：未指定 `::`、loopback `::1`、IPv4 映射 `::ffff:0:0/96`、IPv4 转换 `::ffff:0:0:0/96` 与已废弃的
///   IPv4 兼容 `::/96`（一律拒绝）、文档 `2001:db8::/32`、本地使用的 NAT64 `64:ff9b:1::/48`、唯一本地 `fc00::/7`、
///   链路本地 `fe80::/10`、已废弃的站点本地 `fec0::/10`、组播 `ff00::/8`；
///   NAT64 `64:ff9b::/96` 按其中嵌入的 IPv4 地址判断（只有 IPv6 的网络经 DNS64 访问公网站点时用到）。
///
/// 基准测试网段 `198.18.0.0/15` **不**拒绝：Clash 等代理软件的 fake-ip 模式让域名解析到这个网段、再由本机的
/// 透明代理接管，拒绝它会让这类环境中的下载全部失败。它不会路由到内网服务，放行的风险可以接受。
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(o[0] == 0
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || (o[0] == 100 && (o[1] & 0xc0) == 64)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || ip.is_multicast()
        || o[0] >= 240)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    if ip.to_ipv4_mapped().is_some() {
        return false;
    }
    // :: 与 ::1 也在 ::/96 之内
    if s[..6].iter().all(|&x| x == 0) {
        return false;
    }
    // IPv4 转换地址 ::ffff:0:a.b.c.d（SIIT）
    if s[..4].iter().all(|&x| x == 0) && s[4] == 0xffff && s[5] == 0 {
        return false;
    }
    if let Some(v4) = nat64_v4(ip) {
        return is_public_v4(v4);
    }
    !((s[0] == 0x2001 && s[1] == 0x0db8)
        || (s[0] == 0x64 && s[1] == 0xff9b && s[2] == 1)
        || (s[0] & 0xfe00) == 0xfc00
        || (s[0] & 0xffc0) == 0xfe80
        || (s[0] & 0xffc0) == 0xfec0
        || (s[0] & 0xff00) == 0xff00)
}

/// `ConfiguredEndpoint` 允许连接的地址：loopback 与私网都允许，只拒绝下列几类（不是服务端点，或是云服务的
/// 元数据地址）。
///
/// - IPv4：`0.0.0.0/8`（含未指定）、链路本地 `169.254/16`、组播 `224/4`、保留 `240/4`（含广播）；
/// - IPv6：未指定 `::` 与已废弃的 IPv4 兼容 `::/96`（`::1` 除外）、链路本地 `fe80::/10`、组播 `ff00::/8`；
///   IPv4 映射 `::ffff:0:0/96` 与 NAT64 `64:ff9b::/96` 按其中的 IPv4 地址判断。
pub fn is_endpoint_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_endpoint_v4(v4),
        IpAddr::V6(v6) => is_endpoint_v6(v6),
    }
}

fn is_endpoint_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(o[0] == 0 || ip.is_link_local() || ip.is_multicast() || o[0] >= 240)
}

fn is_endpoint_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_endpoint_v4(v4);
    }
    if ip.is_loopback() {
        return true;
    }
    let s = ip.segments();
    if s[..6].iter().all(|&x| x == 0) {
        return false;
    }
    if let Some(v4) = nat64_v4(ip) {
        return is_endpoint_v4(v4);
    }
    !((s[0] & 0xffc0) == 0xfe80 || (s[0] & 0xff00) == 0xff00)
}

/// NAT64 `64:ff9b::/96` 中嵌入的 IPv4 地址。
fn nat64_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let s = ip.segments();
    if s[0] == 0x64 && s[1] == 0xff9b && s[2..6].iter().all(|&x| x == 0) {
        let [a, b] = s[6].to_be_bytes();
        let [c, d] = s[7].to_be_bytes();
        Some(Ipv4Addr::new(a, b, c, d))
    } else {
        None
    }
}

/// `ConfiguredEndpoint` 不经代理、直接连接的主机：`localhost`，以及 loopback 或私网的字面 IP
/// （`10/8`、`172.16/12`、`192.168/16`、CGNAT `100.64/10`、唯一本地 `fc00::/7`，含 IPv4 映射的形式）。
pub(crate) fn is_direct_endpoint(url: &Url) -> bool {
    fn local_v4(ip: Ipv4Addr) -> bool {
        let o = ip.octets();
        ip.is_loopback() || ip.is_private() || (o[0] == 100 && (o[1] & 0xc0) == 64)
    }
    match url.host() {
        Some(Host::Domain(d)) => is_localhost(&normalize_host(d)),
        Some(Host::Ipv4(ip)) => local_v4(ip),
        Some(Host::Ipv6(ip)) => match ip.to_ipv4_mapped() {
            Some(v4) => local_v4(v4),
            None => ip.is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00,
        },
        None => false,
    }
}

/// `localhost` 与它的子域名（RFC 6761）。
fn is_localhost(host: &str) -> bool {
    host == "localhost" || host.ends_with(".localhost")
}

/// 按策略检查一个 URL（请求本身与重定向的每一跳）。`allow_local` 只在测试客户端中为 true：放行 http 与
/// loopback（字面 IP、`localhost`），其余规则不变。
pub(crate) fn check_url(url: &Url, policy: &Policy, allow_local: bool) -> Result<(), NetError> {
    let shown = || redact_url(url.as_str());
    match policy {
        Policy::PublicHttps => {
            let scheme_ok = url.scheme() == "https" || (allow_local && url.scheme() == "http");
            if !scheme_ok {
                return Err(NetError::Blocked(format!("{} must use https://", shown())));
            }
            match url.host() {
                None => Err(NetError::Blocked(format!("{} has no host", shown()))),
                Some(Host::Ipv4(ip)) => literal_ip(IpAddr::V4(ip), allow_local, &shown()),
                Some(Host::Ipv6(ip)) => literal_ip(IpAddr::V6(ip), allow_local, &shown()),
                Some(Host::Domain(d)) => {
                    let d = normalize_host(d);
                    if d.is_empty() {
                        Err(NetError::Blocked(format!("{} has no host", shown())))
                    } else if is_localhost(&d) && !allow_local {
                        Err(NetError::Blocked(format!(
                            "{}: localhost is not allowed",
                            shown()
                        )))
                    } else {
                        Ok(())
                    }
                }
            }
        }
        Policy::ConfiguredEndpoint { origin } => {
            if Origin::of(url).as_ref() != Some(origin) {
                return Err(NetError::Blocked(format!(
                    "{}: only {origin} is allowed (redirects to another origin are not followed)",
                    shown()
                )));
            }
            let ip = match url.host() {
                Some(Host::Ipv4(ip)) => Some(IpAddr::V4(ip)),
                Some(Host::Ipv6(ip)) => Some(IpAddr::V6(ip)),
                _ => None,
            };
            match ip {
                Some(ip) if !is_endpoint_ip(ip) => Err(NetError::Blocked(format!(
                    "{}: link-local, multicast, unspecified and reserved addresses are not allowed",
                    shown()
                ))),
                _ => Ok(()),
            }
        }
    }
}

fn literal_ip(ip: IpAddr, allow_local: bool, shown: &str) -> Result<(), NetError> {
    if allow_local && ip.is_loopback() {
        return Ok(());
    }
    Err(NetError::Blocked(format!(
        "{shown}: literal IP addresses are not allowed"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn public_and_non_public_addresses() {
        for s in [
            "0.0.0.0",
            "0.1.2.3",
            "127.0.0.1",
            "127.255.0.9",
            "10.0.0.1",
            "10.255.255.255",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.255",
            "224.0.0.1",
            "239.255.255.250",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:8.8.8.8",
            "::ffff:127.0.0.1",
            "::8.8.8.8",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "febf::1",
            "fec0::1",
            "ff02::1",
            "64:ff9b::7f00:1",
            "64:ff9b::a00:1",
            "64:ff9b::c0a8:101",
            "192.0.0.1",
            "192.0.0.170",
            "2001:db8::1",
            "2001:db8:ffff::1",
            "::ffff:0:8.8.8.8",
            "::ffff:0:127.0.0.1",
            "64:ff9b:1::808:808",
            "64:ff9b:1:ffff::1",
        ] {
            assert!(!is_public_ip(ip(s)), "{s} must not be public");
        }
        for s in [
            "8.8.8.8",
            "1.1.1.1",
            "100.63.255.255",
            "100.128.0.1",
            "172.15.255.255",
            "172.32.0.1",
            "192.169.0.1",
            "223.255.255.255",
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
            "64:ff9b::808:808",
            "fbff::1",
            "192.0.1.1",
            "191.255.255.255",
            "2001:db9::1",
            "2001:4860::1",
            // fake-ip（Clash 等）用的基准测试网段：放行
            "198.18.0.1",
            "198.19.255.255",
        ] {
            assert!(is_public_ip(ip(s)), "{s} must be public");
        }
    }

    #[test]
    fn public_https_rules() {
        let check = |u: &str, allow_local: bool| {
            check_url(&Url::parse(u).unwrap(), &Policy::PublicHttps, allow_local)
        };
        assert_eq!(check("https://huggingface.co/x", false), Ok(()));
        assert_eq!(check("https://Example.COM./x", false), Ok(()));
        for u in [
            "http://huggingface.co/x",
            "ftp://huggingface.co/x",
            "https://127.0.0.1/x",
            "https://8.8.8.8/x",
            "https://[::1]/x",
            "https://[2606:4700::1]/x",
            "https://2130706433/x",
            "https://localhost/x",
            "https://LOCALHOST./x",
            "https://a.localhost/x",
        ] {
            assert!(
                matches!(check(u, false), Err(NetError::Blocked(_))),
                "{u} must be blocked"
            );
        }
        // 测试客户端：放行 http 与 loopback，其余规则不变
        assert_eq!(check("http://127.0.0.1:8080/x", true), Ok(()));
        assert_eq!(check("http://localhost:8080/x", true), Ok(()));
        assert_eq!(check("http://[::1]:8080/x", true), Ok(()));
        assert!(matches!(
            check("http://10.0.0.1/x", true),
            Err(NetError::Blocked(_))
        ));
        assert!(matches!(
            check("ftp://127.0.0.1/x", true),
            Err(NetError::Blocked(_))
        ));
    }

    #[test]
    fn endpoint_addresses() {
        for s in [
            "0.0.0.0",
            "169.254.169.254",
            "169.254.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "240.0.0.1",
            "::",
            "::a9fe:a9fe",
            "::ffff:169.254.169.254",
            "64:ff9b::a9fe:a9fe",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(!is_endpoint_ip(ip(s)), "{s} must be rejected");
        }
        for s in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.5.4",
            "192.168.1.5",
            "100.64.0.1",
            "8.8.8.8",
            "::1",
            "::ffff:127.0.0.1",
            "fd00::1",
            "2606:4700::1",
        ] {
            assert!(is_endpoint_ip(ip(s)), "{s} must be allowed");
        }
    }

    #[test]
    fn direct_endpoints() {
        let direct = |u: &str| is_direct_endpoint(&Url::parse(u).unwrap());
        for u in [
            "http://localhost:11434/v1",
            "http://LOCALHOST./v1",
            "http://127.0.0.1:8080/",
            "http://10.1.2.3/",
            "http://172.20.0.2/",
            "http://192.168.1.5:8080/",
            "http://100.100.1.1/",
            "http://[::1]:8080/",
            "http://[fd00::5]/",
            "http://[::ffff:192.168.1.5]/",
        ] {
            assert!(direct(u), "{u}");
        }
        for u in [
            "https://api.example.com/v1",
            "http://llm.internal/v1",
            "http://8.8.8.8/",
            "http://[2606:4700::1]/",
        ] {
            assert!(!direct(u), "{u}");
        }
    }

    #[test]
    fn configured_endpoint_rejects_link_local_literals() {
        for u in [
            "http://169.254.169.254/latest/meta-data",
            "http://[fe80::1]:8080/",
            "http://224.0.0.1/",
            "http://0.0.0.0:8080/",
        ] {
            let policy = Policy::ConfiguredEndpoint {
                origin: Origin::parse(u).unwrap(),
            };
            assert!(
                matches!(
                    check_url(&Url::parse(u).unwrap(), &policy, false),
                    Err(NetError::Blocked(_))
                ),
                "{u}"
            );
        }
    }

    #[test]
    fn configured_endpoint_allows_only_its_origin() {
        let origin = Origin::parse("http://192.168.1.5:8080/v1").unwrap();
        assert_eq!(origin.to_string(), "http://192.168.1.5:8080");
        let policy = Policy::ConfiguredEndpoint { origin };
        let check = |u: &str| check_url(&Url::parse(u).unwrap(), &policy, false);
        assert_eq!(check("http://192.168.1.5:8080/v1/chat"), Ok(()));
        for u in [
            "https://192.168.1.5:8080/v1",
            "http://192.168.1.5:8081/v1",
            "http://192.168.1.6:8080/v1",
            "http://example.com/",
        ] {
            assert!(matches!(check(u), Err(NetError::Blocked(_))), "{u}");
        }
        let https = Origin::parse("https://LLM.example.com/").unwrap();
        assert_eq!(https.to_string(), "https://llm.example.com:443");
        assert_eq!(
            Origin::parse("https://llm.example.com:443/x").unwrap(),
            https
        );
        assert!(Origin::parse("file:///tmp/x").is_err());
        assert!(Origin::parse("not a url").is_err());
    }
}
