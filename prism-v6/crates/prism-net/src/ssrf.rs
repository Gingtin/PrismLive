//! SSRF & outbound URL policy guard for platform adapters and sandboxed plugins.
//!
//! Blocks loopback, RFC1918 private networks, CGNAT, link-local, reserved, and ULA IPv6 ranges,
//! while explicitly allowing `198.18.0.0/15` (RFC 2544 / transparent proxy fake-IP range).
//! Includes a DNS-pinning `SafeDnsResolver` for `reqwest` to prevent DNS rebinding.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use prism_core_types::{PrismError, PrismResult};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use serde::{Deserialize, Serialize};
use url::Url;

const DNS_CACHE_TTL: Duration = Duration::from_secs(30);
const DNS_CACHE_MAX_ENTRIES: usize = 512;

/// Outbound network SSRF enforcement policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboundPolicy {
    /// Default production policy: permits public IPs and `198.18.0.0/15` fake-IP,
    /// blocking loopback, RFC1918, CGNAT, link-local, metadata, and ULA ranges.
    #[default]
    StrictSsrf,
    /// Allows RFC1918 private IPv4 and IPv6 ULA (e.g. user-configured LAN IPTV/udpxy),
    /// while still blocking loopback, link-local/cloud metadata, unspecified, and broadcast.
    AllowPrivateLan,
    /// Permits loopback and private IPs (strictly opt-in for local test harnesses).
    AllowLoopback,
}

/// Checks whether an IPv4 address is inside `198.18.0.0/15` (transparent proxy fake-IP).
#[inline]
pub fn is_transparent_proxy_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 198 && (octets[1] == 18 || octets[1] == 19)
}

/// Checks whether an IP address is permitted under strict SSRF policy.
pub fn is_allowed_ip(ip: IpAddr) -> bool {
    is_allowed_ip_with_policy(ip, OutboundPolicy::StrictSsrf)
}

/// Checks whether an IP address is permitted under the given [`OutboundPolicy`].
pub fn is_allowed_ip_with_policy(ip: IpAddr, policy: OutboundPolicy) -> bool {
    if policy == OutboundPolicy::AllowLoopback {
        return true;
    }
    match ip {
        IpAddr::V4(v4) => {
            if is_transparent_proxy_ipv4(v4) {
                return true;
            }
            if policy == OutboundPolicy::AllowPrivateLan && v4.is_private() {
                return true;
            }
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || is_this_network_v4(v4)
                || is_reserved_v4(v4)
                || is_cgnat_v4(v4))
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_allowed_ip_with_policy(IpAddr::V4(mapped), policy);
            }
            if let Some(compat) = ipv4_compatible_v6(v6) {
                return is_allowed_ip_with_policy(IpAddr::V4(compat), policy);
            }
            if policy == OutboundPolicy::AllowPrivateLan && is_ula_v6(v6) {
                return true;
            }
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || is_ula_v6(v6)
                || is_link_local_v6(v6))
        }
    }
}

/// `0.0.0.0/8` ("this network", RFC 1122).
#[inline]
fn is_this_network_v4(v4: Ipv4Addr) -> bool {
    v4.octets()[0] == 0
}

/// `240.0.0.0/4` (Class E reserved, RFC 1112).
#[inline]
fn is_reserved_v4(v4: Ipv4Addr) -> bool {
    v4.octets()[0] >= 240
}

#[inline]
fn is_cgnat_v4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    o[0] == 100 && (64..=127).contains(&o[1])
}

/// Deprecated IPv4-compatible IPv6 (`::a.b.c.d`, excluding `::` and `::1`).
#[inline]
fn ipv4_compatible_v6(v6: Ipv6Addr) -> Option<Ipv4Addr> {
    let segs = v6.segments();
    if segs[0..6] == [0, 0, 0, 0, 0, 0] && !(segs[6] == 0 && segs[7] <= 1) {
        let o = v6.octets();
        Some(Ipv4Addr::new(o[12], o[13], o[14], o[15]))
    } else {
        None
    }
}

#[inline]
fn is_ula_v6(v6: Ipv6Addr) -> bool {
    (v6.segments()[0] & 0xfe00) == 0xfc00
}

#[inline]
fn is_link_local_v6(v6: Ipv6Addr) -> bool {
    (v6.segments()[0] & 0xffc0) == 0xfe80
}

/// Validates an outbound URL scheme and literal host before dialing under strict SSRF policy.
pub fn validate_outbound_url(raw: &str) -> PrismResult<Url> {
    validate_outbound_url_with_policy(raw, OutboundPolicy::StrictSsrf)
}

/// Validates an outbound URL scheme and literal host before dialing under `policy`.
pub fn validate_outbound_url_with_policy(raw: &str, policy: OutboundPolicy) -> PrismResult<Url> {
    let parsed =
        Url::parse(raw).map_err(|e| PrismError::SecurityPolicy(format!("invalid URL: {e}")))?;

    match parsed.scheme() {
        "http" | "https" | "ws" | "wss" => {}
        scheme => {
            return Err(PrismError::SecurityPolicy(format!(
                "disallowed URL scheme `{scheme}`"
            )));
        }
    }

    let host = parsed
        .host_str()
        .ok_or_else(|| PrismError::SecurityPolicy("missing host".to_string()))?;

    if policy != OutboundPolicy::AllowLoopback {
        let normalized_host = host.trim_end_matches('.').to_ascii_lowercase();
        if normalized_host == "localhost" || normalized_host.ends_with(".localhost") {
            return Err(PrismError::SecurityPolicy(
                "loopback hostname blocked".to_string(),
            ));
        }
    }

    let trimmed = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        if !is_allowed_ip_with_policy(ip, policy) {
            return Err(PrismError::SecurityPolicy(format!(
                "disallowed target IP `{ip}`"
            )));
        }
    }

    Ok(parsed)
}

/// Resolves `host:port` and verifies that EVERY resolved IP satisfies `policy`,
/// failing closed on loopback, RFC1918, metadata, or reserved addresses under `StrictSsrf`.
pub async fn resolve_and_validate_host(
    host: &str,
    port: u16,
    policy: OutboundPolicy,
) -> PrismResult<Vec<SocketAddr>> {
    let raw = host.trim();
    if raw.is_empty() {
        return Err(PrismError::SecurityPolicy("missing host".to_string()));
    }
    let unbracketed = raw.trim_start_matches('[').trim_end_matches(']');
    if policy != OutboundPolicy::AllowLoopback {
        let normalized = unbracketed.trim_end_matches('.').to_ascii_lowercase();
        if normalized == "localhost" || normalized.ends_with(".localhost") {
            return Err(PrismError::SecurityPolicy(
                "loopback hostname blocked".to_string(),
            ));
        }
    }
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        if !is_allowed_ip_with_policy(ip, policy) {
            return Err(PrismError::SecurityPolicy(format!(
                "disallowed target IP `{ip}`"
            )));
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let resolved: Vec<SocketAddr> = tokio::net::lookup_host((unbracketed, port))
        .await
        .map_err(|e| PrismError::Network(format!("DNS resolve failed for `{unbracketed}`: {e}")))?
        .collect();
    if resolved.is_empty() {
        return Err(PrismError::Network(format!(
            "no DNS records found for `{unbracketed}`"
        )));
    }
    for addr in &resolved {
        if !is_allowed_ip_with_policy(addr.ip(), policy) {
            return Err(PrismError::SecurityPolicy(format!(
                "resolved IP `{}` for `{unbracketed}` blocked by SSRF policy",
                addr.ip()
            )));
        }
    }
    Ok(resolved)
}

#[derive(Debug, Clone)]
struct DnsCacheEntry {
    expires_at: Instant,
    addrs: Vec<SocketAddr>,
}

/// DNS-pinning resolver for `reqwest` that validates every resolved IP against `policy`
/// to prevent DNS rebinding into loopback, link-local, or disallowed private networks,
/// with a bounded short-TTL cache to reduce cold-start and failover DNS latency.
#[derive(Debug, Default, Clone)]
pub struct SafeDnsResolver {
    policy: OutboundPolicy,
    cache: Arc<Mutex<HashMap<String, DnsCacheEntry>>>,
}

impl SafeDnsResolver {
    pub fn with_policy(policy: OutboundPolicy) -> Self {
        Self {
            policy,
            cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn cache_get(&self, host_key: &str, now: Instant) -> Option<Vec<SocketAddr>> {
        let guard = self.cache.lock();
        guard
            .get(host_key)
            .filter(|e| e.expires_at > now)
            .map(|e| e.addrs.clone())
    }

    fn cache_put(&self, host_key: String, addrs: Vec<SocketAddr>, now: Instant) {
        let mut guard = self.cache.lock();
        if guard.len() >= DNS_CACHE_MAX_ENTRIES {
            guard.retain(|_, v| v.expires_at > now);
            if guard.len() >= DNS_CACHE_MAX_ENTRIES {
                guard.clear();
            }
        }
        guard.insert(
            host_key,
            DnsCacheEntry {
                expires_at: now + DNS_CACHE_TTL,
                addrs,
            },
        );
    }
}

impl Resolve for SafeDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        let host_key = host.to_ascii_lowercase();
        let policy = self.policy;
        let resolver = self.clone();
        Box::pin(async move {
            let now = Instant::now();
            if let Some(cached) = resolver.cache_get(&host_key, now) {
                let iter: Addrs = Box::new(cached.into_iter());
                return Ok(iter);
            }
            let addrs = tokio::net::lookup_host((host.as_str(), 0)).await?;
            let allowed: Vec<SocketAddr> = addrs
                .filter(|a| is_allowed_ip_with_policy(a.ip(), policy))
                .collect();
            if allowed.is_empty() {
                return Err(Box::new(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("all resolved IPs for `{host}` blocked by SSRF policy"),
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            resolver.cache_put(host_key, allowed.clone(), now);
            let iter: Addrs = Box::new(allowed.into_iter());
            Ok(iter)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_loopback_and_private_ranges() {
        assert!(validate_outbound_url("http://127.0.0.1:8080/live").is_err());
        assert!(validate_outbound_url("http://localhost/test").is_err());
        assert!(validate_outbound_url("http://LOCALHOST./test").is_err());
        assert!(validate_outbound_url("http://sub.LOCALHOST./test").is_err());
        assert!(validate_outbound_url("https://192.168.1.1/admin").is_err());
        assert!(validate_outbound_url("https://169.254.169.254/latest").is_err());
        assert!(validate_outbound_url("https://0.1.2.3/this-net").is_err());
        assert!(validate_outbound_url("https://240.0.0.1/reserved").is_err());
        assert!(validate_outbound_url("https://100.64.0.1/cgnat").is_err());
        assert!(validate_outbound_url("file:///etc/passwd").is_err());
    }

    #[test]
    fn blocks_adversarial_ipv6_mapped_compatible_ula_and_link_local() {
        assert!(validate_outbound_url("http://[::1]:8080/").is_err());
        assert!(validate_outbound_url("http://[::ffff:127.0.0.1]/").is_err());
        assert!(validate_outbound_url("http://[::ffff:10.0.0.5]/").is_err());
        assert!(validate_outbound_url("http://[::127.0.0.1]/").is_err());
        assert!(validate_outbound_url("http://[fc00::1]/").is_err());
        assert!(validate_outbound_url("http://[fe80::1]/").is_err());
        // IPv4-mapped transparent proxy fake-IP (198.18.0.0/15) must remain allowed.
        assert!(validate_outbound_url("https://[::ffff:198.18.0.5]/stream").is_ok());
    }

    #[test]
    fn allows_public_and_transparent_proxy_fake_ip() {
        assert!(validate_outbound_url("https://api.live.bilibili.com/room").is_ok());
        assert!(validate_outbound_url("https://198.18.0.42/stream.flv").is_ok());
        assert!(validate_outbound_url("wss://198.19.255.1/danmaku").is_ok());
    }

    #[test]
    fn private_lan_policy_allows_rfc1918_and_ula_but_blocks_loopback_and_metadata() {
        assert!(validate_outbound_url_with_policy(
            "http://192.168.1.1:4022/udp/239.0.0.1:5000",
            OutboundPolicy::AllowPrivateLan
        )
        .is_ok());
        assert!(validate_outbound_url_with_policy(
            "http://[fd00::10]:8080/live.m3u8",
            OutboundPolicy::AllowPrivateLan
        )
        .is_ok());
        assert!(validate_outbound_url_with_policy(
            "http://127.0.0.1:8080/",
            OutboundPolicy::AllowPrivateLan
        )
        .is_err());
        assert!(validate_outbound_url_with_policy(
            "http://169.254.169.254/latest",
            OutboundPolicy::AllowPrivateLan
        )
        .is_err());
        assert!(validate_outbound_url_with_policy(
            "http://[::ffff:127.0.0.1]/",
            OutboundPolicy::AllowPrivateLan
        )
        .is_err());
    }

    #[test]
    fn dns_cache_stores_respects_ttl_and_bounds_entries() {
        let resolver = SafeDnsResolver::with_policy(OutboundPolicy::StrictSsrf);
        let now = Instant::now();
        let addr: SocketAddr = "93.184.216.34:0".parse().unwrap();
        resolver.cache_put("example.com".to_string(), vec![addr], now);
        assert_eq!(
            resolver.cache_get("example.com", now + Duration::from_secs(5)),
            Some(vec![addr])
        );
        assert_eq!(
            resolver.cache_get("example.com", now + DNS_CACHE_TTL + Duration::from_secs(1)),
            None
        );
    }

    #[tokio::test]
    async fn resolve_and_validate_host_blocks_private_loopback_metadata_and_allows_fake_ip() {
        for blocked in [
            "::1",
            "[::1]",
            "169.254.169.254",
            "192.168.1.1",
            "10.0.0.1",
            "localhost",
            "127.0.0.1",
        ] {
            let res = resolve_and_validate_host(blocked, 443, OutboundPolicy::StrictSsrf).await;
            assert!(
                matches!(res, Err(PrismError::SecurityPolicy(_))),
                "expected SecurityPolicy for {blocked}, got {res:?}"
            );
        }
        let ok = resolve_and_validate_host("198.18.0.1", 443, OutboundPolicy::StrictSsrf)
            .await
            .unwrap();
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].ip().to_string(), "198.18.0.1");
        assert_eq!(ok[0].port(), 443);
    }
}
