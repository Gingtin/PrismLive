//! SSRF & outbound URL policy guard for `purelive_core_rs`.
//!
//! Blocks loopback, RFC1918 private networks, CGNAT, link-local, reserved, and ULA IPv6 ranges
//! under `StrictSsrf`, while allowing `198.18.0.0/15` (transparent proxy fake-IP).

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::Url;
use serde::{Deserialize, Serialize};

/// Outbound network SSRF enforcement policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboundPolicy {
    /// Default production policy: permits public IPs and `198.18.0.0/15` fake-IP.
    #[default]
    StrictSsrf,
    /// Allows RFC1918 private IPv4 and IPv6 ULA while still blocking loopback and link-local/metadata.
    AllowPrivateLan,
    /// Permits loopback and private IPs (strictly opt-in for local test harnesses).
    AllowLoopback,
}

#[inline]
pub fn is_transparent_proxy_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 198 && (octets[1] == 18 || octets[1] == 19)
}

#[inline]
fn is_this_network_v4(v4: Ipv4Addr) -> bool {
    v4.octets()[0] == 0
}

#[inline]
fn is_reserved_v4(v4: Ipv4Addr) -> bool {
    v4.octets()[0] >= 240
}

#[inline]
fn is_cgnat_v4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    o[0] == 100 && (64..=127).contains(&o[1])
}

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

pub fn validate_outbound_url_with_policy(raw: &str, policy: OutboundPolicy) -> Result<Url, String> {
    let parsed = Url::parse(raw).map_err(|e| format!("invalid URL: {e}"))?;

    match parsed.scheme() {
        "http" | "https" | "ws" | "wss" => {}
        scheme => return Err(format!("disallowed URL scheme `{scheme}`")),
    }

    let host = parsed
        .host_str()
        .ok_or_else(|| "missing host".to_string())?;

    if policy != OutboundPolicy::AllowLoopback {
        let normalized_host = host.trim_end_matches('.').to_ascii_lowercase();
        if normalized_host == "localhost" || normalized_host.ends_with(".localhost") {
            return Err("loopback hostname blocked".to_string());
        }
    }

    let trimmed = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        if !is_allowed_ip_with_policy(ip, policy) {
            return Err(format!("disallowed target IP `{ip}`"));
        }
    }

    Ok(parsed)
}

#[derive(Debug, Default, Clone)]
pub struct SafeDnsResolver {
    policy: OutboundPolicy,
}

impl SafeDnsResolver {
    pub fn with_policy(policy: OutboundPolicy) -> Self {
        Self { policy }
    }
}

impl Resolve for SafeDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        let policy = self.policy;
        Box::pin(async move {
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
            let iter: Addrs = Box::new(allowed.into_iter());
            Ok(iter)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_ssrf_blocks_loopback_private_and_allows_fake_ip() {
        assert!(validate_outbound_url_with_policy("http://127.0.0.1:8080/", OutboundPolicy::StrictSsrf).is_err());
        assert!(validate_outbound_url_with_policy("http://localhost/", OutboundPolicy::StrictSsrf).is_err());
        assert!(validate_outbound_url_with_policy("http://169.254.169.254/", OutboundPolicy::StrictSsrf).is_err());
        assert!(validate_outbound_url_with_policy("http://[::ffff:127.0.0.1]/", OutboundPolicy::StrictSsrf).is_err());
        assert!(validate_outbound_url_with_policy("https://198.18.0.42/live.flv", OutboundPolicy::StrictSsrf).is_ok());
        assert!(validate_outbound_url_with_policy("http://192.168.1.10/live", OutboundPolicy::AllowPrivateLan).is_ok());
        assert!(validate_outbound_url_with_policy("http://127.0.0.1:8080/", OutboundPolicy::AllowPrivateLan).is_err());
    }
}
