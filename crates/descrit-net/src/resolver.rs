//! 自定义 DNS 解析器：连接只用过滤后的地址（docs/05 §7）。
//!
//! 解析与过滤在同一处完成，reqwest 只拿到过滤后的地址去连接，不会另行解析（防 DNS rebinding：先解析检查、
//! 再由别处重新解析，第二次可能得到另一个地址）。代理的主机名由用户配置，是可信的：解析结果不过滤
//! （公司代理通常在内网）。

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};

use crate::guard::{is_endpoint_ip, is_public_ip, normalize_host};

type LookupFuture = Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send>>;
type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// 把主机名解析为地址（可以注入，测试中给出固定的解析结果）。
pub(crate) trait Lookup: Send + Sync {
    fn lookup(&self, host: String) -> LookupFuture;
}

/// 操作系统的解析（getaddrinfo，在 tokio 的阻塞线程中执行）。
pub(crate) struct SystemLookup;

impl Lookup for SystemLookup {
    fn lookup(&self, host: String) -> LookupFuture {
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host.as_str(), 0)).await?;
            Ok(addrs.map(|a| a.ip()).collect())
        })
    }
}

/// 固定的解析结果（测试）。没有列出的名称解析失败。
pub(crate) struct StaticLookup(pub HashMap<String, Vec<IpAddr>>);

impl Lookup for StaticLookup {
    fn lookup(&self, host: String) -> LookupFuture {
        let found = self.0.get(&host).cloned();
        Box::pin(async move {
            found.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("{host}: no such host (test lookup)"),
                )
            })
        })
    }
}

/// 解析结果全部被过滤掉时的错误（经 reqwest 的错误链返回，由客户端识别为 `NetError::Blocked`）。
#[derive(Debug)]
pub(crate) struct GuardError(pub String);

impl std::fmt::Display for GuardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GuardError {}

/// 解析结果中允许连接的地址。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AddressRule {
    /// `PublicHttps`：只允许公网地址；测试客户端另放行 loopback
    Public { allow_loopback: bool },
    /// `ConfiguredEndpoint`：拒绝链路本地、组播、未指定与保留地址
    Endpoint,
}

impl AddressRule {
    fn allows(self, ip: IpAddr) -> bool {
        match self {
            Self::Public { allow_loopback } => {
                is_public_ip(ip) || (allow_loopback && ip.is_loopback())
            }
            Self::Endpoint => is_endpoint_ip(ip),
        }
    }

    fn rejected(self) -> &'static str {
        match self {
            Self::Public { .. } => "non-public addresses",
            Self::Endpoint => "link-local, multicast, unspecified or reserved addresses",
        }
    }
}

/// 过滤解析结果的解析器：只把允许的地址交给连接器。
pub(crate) struct GuardedResolver {
    pub lookup: Arc<dyn Lookup>,
    /// 配置的代理主机名（已规范化）：解析结果不过滤
    pub proxy_hosts: HashSet<String>,
    pub rule: AddressRule,
}

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = normalize_host(name.as_str());
        let trusted = self.proxy_hosts.contains(&host);
        let lookup = self.lookup.lookup(host.clone());
        let rule = self.rule;
        Box::pin(async move {
            let ips = lookup.await?;
            if trusted {
                return Ok::<Addrs, BoxError>(addrs(ips));
            }
            let (kept, dropped): (Vec<IpAddr>, Vec<IpAddr>) =
                ips.into_iter().partition(|ip| rule.allows(*ip));
            if !dropped.is_empty() {
                tracing::warn!(
                    host,
                    dropped = ?dropped,
                    kept = kept.len(),
                    "outbound guard: ignoring {}",
                    rule.rejected()
                );
            }
            if kept.is_empty() {
                return Err(Box::new(GuardError(format!(
                    "{host} resolves only to {}",
                    rule.rejected()
                ))) as BoxError);
            }
            Ok(addrs(kept))
        })
    }
}

/// 端口为 0：连接器按 URL 中的端口（或协议的默认端口）替换。
fn addrs(ips: Vec<IpAddr>) -> Addrs {
    Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolver(
        entries: &[(&str, &[&str])],
        proxy_hosts: &[&str],
        rule: AddressRule,
    ) -> GuardedResolver {
        GuardedResolver {
            lookup: Arc::new(StaticLookup(
                entries
                    .iter()
                    .map(|(h, list)| (h.to_string(), ips(list)))
                    .collect(),
            )),
            proxy_hosts: proxy_hosts.iter().map(|s| s.to_string()).collect(),
            rule,
        }
    }

    const PUBLIC: AddressRule = AddressRule::Public {
        allow_loopback: false,
    };

    async fn resolve(r: &GuardedResolver, name: &str) -> Result<Vec<IpAddr>, String> {
        match r.resolve(name.parse().unwrap()).await {
            Ok(addrs) => Ok(addrs.map(|a| a.ip()).collect()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn ips(list: &[&str]) -> Vec<IpAddr> {
        list.iter().map(|s| s.parse().unwrap()).collect()
    }

    #[tokio::test]
    async fn filters_non_public_addresses() {
        let r = resolver(
            &[
                ("public.test", &["93.184.216.34", "2606:2800:220:1::1"]),
                (
                    "mixed.test",
                    &["10.0.0.7", "93.184.216.34", "::1", "::ffff:1.2.3.4"],
                ),
                ("private.test", &["127.0.0.1", "192.168.0.10", "fd00::1"]),
                ("proxy.test", &["10.1.2.3"]),
            ],
            &["proxy.test"],
            PUBLIC,
        );
        assert_eq!(
            resolve(&r, "public.test").await.unwrap(),
            ips(&["93.184.216.34", "2606:2800:220:1::1"])
        );
        // 只连接公网地址
        assert_eq!(
            resolve(&r, "Mixed.Test.").await.unwrap(),
            ips(&["93.184.216.34"])
        );
        let err = resolve(&r, "private.test").await.unwrap_err();
        assert!(err.contains("non-public"), "{err}");
        // 配置的代理：不过滤
        assert_eq!(resolve(&r, "proxy.test").await.unwrap(), ips(&["10.1.2.3"]));
        assert!(resolve(&r, "unknown.test").await.is_err());
    }

    #[tokio::test]
    async fn test_client_allows_loopback_only() {
        let r = resolver(
            &[("local.test", &["127.0.0.1"]), ("lan.test", &["10.0.0.1"])],
            &[],
            AddressRule::Public {
                allow_loopback: true,
            },
        );
        assert!(resolve(&r, "local.test").await.is_ok());
        assert!(resolve(&r, "lan.test").await.is_err());
    }

    #[tokio::test]
    async fn endpoint_rule_rejects_only_link_local_and_the_like() {
        let r = resolver(
            &[
                ("lan.test", &["192.168.1.5", "127.0.0.1"]),
                ("metadata.test", &["169.254.169.254", "fe80::1"]),
                ("mixed.test", &["169.254.169.254", "10.0.0.9"]),
            ],
            &[],
            AddressRule::Endpoint,
        );
        assert_eq!(
            resolve(&r, "lan.test").await.unwrap(),
            ips(&["192.168.1.5", "127.0.0.1"])
        );
        let err = resolve(&r, "metadata.test").await.unwrap_err();
        assert!(err.contains("link-local"), "{err}");
        assert_eq!(resolve(&r, "mixed.test").await.unwrap(), ips(&["10.0.0.9"]));
    }
}
