//! SSRF & outbound URL policy guard for platform adapters and sandboxed plugins.
//!
//! Blocks loopback, RFC1918 private networks, CGNAT, link-local, reserved, and ULA IPv6 ranges,
//! while explicitly allowing `198.18.0.0/15` (RFC 2544 / transparent proxy fake-IP range).
//! Includes a DNS-pinning `SafeDnsResolver` for `reqwest` to prevent DNS rebinding.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use prism_core_types::{PrismError, PrismResult};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use url::Url;

/// Checks whether an IPv4 address is inside `198.18.0.0/15` (transparent proxy fake-IP).
#[inline]
pub fn is_transparent_proxy_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 198 && (octets[1] == 18 || octets[1] == 19)
}

/// Checks whether an IP address is permitted for outbound adapter requests.
pub fn is_allowed_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            if is_transparent_proxy_ipv4(v4) {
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
                return is_allowed_ip(IpAddr::V4(mapped));
            }
            if let Some(compat) = ipv4_compatible_v6(v6) {
                return is_allowed_ip(IpAddr::V4(compat));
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

/// Validates an outbound URL scheme and literal host before dialing.
pub fn validate_outbound_url(raw: &str) -> PrismResult<Url> {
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

    let normalized_host = host.trim_end_matches('.').to_ascii_lowercase();
    if normalized_host == "localhost" || normalized_host.ends_with(".localhost") {
        return Err(PrismError::SecurityPolicy(
            "loopback hostname blocked".to_string(),
        ));
    }

    let trimmed = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        if !is_allowed_ip(ip) {
            return Err(PrismError::SecurityPolicy(format!(
                "disallowed target IP `{ip}`"
            )));
        }
    }

    Ok(parsed)
}

/// DNS-pinning resolver for `reqwest` that validates every resolved IP against `is_allowed_ip`
/// to prevent DNS rebinding into loopback or RFC1918 networks.
#[derive(Debug, Default, Clone)]
pub struct SafeDnsResolver;

impl Resolve for SafeDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host.as_str(), 0)).await?;
            let allowed: Vec<SocketAddr> = addrs.filter(|a| is_allowed_ip(a.ip())).collect();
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
}
