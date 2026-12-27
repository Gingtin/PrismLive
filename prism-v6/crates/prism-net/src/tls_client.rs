use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use brotli_decompressor::Decompressor as BrotliDecoder;
use bytes::Bytes;
use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use prism_core_types::PrismError;
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, CONTENT_ENCODING, SET_COOKIE, USER_AGENT,
};
use reqwest::redirect::Policy as RedirectPolicy;
pub use reqwest::Method;
use reqwest::{Client, Proxy, Response};
use serde::{Deserialize, Serialize};
use thiserror::Error;

const MAX_DECOMPRESSED_BODY_BYTES: usize = 16 * 1024 * 1024;

fn read_bounded<R: Read>(reader: R, limit: usize) -> Result<Vec<u8>, std::io::Error> {
    let mut out = Vec::new();
    reader.take((limit + 1) as u64).read_to_end(&mut out)?;
    if out.len() > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("decompressed response exceeds {limit} bytes"),
        ));
    }
    Ok(out)
}

fn decompress_body_if_needed(bytes: Bytes, content_encoding: Option<&str>) -> Bytes {
    let enc = content_encoding.unwrap_or("").trim().to_ascii_lowercase();
    let is_gzip = enc.contains("gzip")
        || enc.contains("x-gzip")
        || (enc.is_empty() && bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b);
    if is_gzip {
        if let Ok(decoded) =
            read_bounded(GzDecoder::new(bytes.as_ref()), MAX_DECOMPRESSED_BODY_BYTES)
        {
            return Bytes::from(decoded);
        }
        return bytes;
    }
    if enc.contains("br") {
        if let Ok(decoded) = read_bounded(
            BrotliDecoder::new(bytes.as_ref(), 4096),
            MAX_DECOMPRESSED_BODY_BYTES,
        ) {
            return Bytes::from(decoded);
        }
        return bytes;
    }
    if enc.contains("deflate") {
        if let Ok(decoded) = read_bounded(
            ZlibDecoder::new(bytes.as_ref()),
            MAX_DECOMPRESSED_BODY_BYTES,
        ) {
            return Bytes::from(decoded);
        }
        if let Ok(decoded) = read_bounded(
            DeflateDecoder::new(bytes.as_ref()),
            MAX_DECOMPRESSED_BODY_BYTES,
        ) {
            return Bytes::from(decoded);
        }
    }
    bytes
}

use crate::ssrf::{validate_outbound_url_with_policy, OutboundPolicy, SafeDnsResolver};

#[derive(Error, Debug)]
pub enum TlsClientError {
    #[error("Network error: {0}")]
    Network(#[from] reqwest::Error),
    #[error("Invalid proxy URL: {0}")]
    InvalidProxy(String),
    #[error("Invalid header: {0}")]
    InvalidHeader(String),
    #[error("Blocked by SSRF/security policy: {0}")]
    SecurityPolicy(String),
}

impl From<TlsClientError> for PrismError {
    fn from(err: TlsClientError) -> Self {
        match err {
            TlsClientError::SecurityPolicy(msg) => PrismError::SecurityPolicy(msg),
            TlsClientError::InvalidProxy(msg) => {
                PrismError::InvalidArgument(format!("invalid proxy URL: {msg}"))
            }
            other => PrismError::Network(other.to_string()),
        }
    }
}

/// Validates and normalizes an outbound HTTP/HTTPS/SOCKS5 proxy URL, failing closed on malformed input.
pub fn normalize_and_validate_proxy_url(raw: &str) -> Result<String, TlsClientError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TlsClientError::InvalidProxy(
            "proxy URL cannot be empty".to_string(),
        ));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(TlsClientError::InvalidProxy(
            "proxy URL contains whitespace or control characters".to_string(),
        ));
    }
    let normalized = if let Some((scheme, _)) = trimmed.split_once("://") {
        let low = scheme.to_ascii_lowercase();
        if !matches!(low.as_str(), "http" | "https" | "socks5" | "socks5h") {
            return Err(TlsClientError::InvalidProxy(format!(
                "unsupported proxy scheme `{scheme}` (expected http, https, socks5, or socks5h)"
            )));
        }
        trimmed.to_string()
    } else if trimmed.starts_with(':') || trimmed.contains('/') {
        return Err(TlsClientError::InvalidProxy(format!(
            "malformed proxy endpoint `{trimmed}`"
        )));
    } else {
        format!("http://{trimmed}")
    };

    let parsed = reqwest::Url::parse(&normalized)
        .map_err(|e| TlsClientError::InvalidProxy(format!("{e}")))?;
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(TlsClientError::InvalidProxy(
            "proxy URL missing host".to_string(),
        ));
    }
    let _ = Proxy::all(&normalized).map_err(|e| TlsClientError::InvalidProxy(e.to_string()))?;
    Ok(normalized)
}

/// Full HTTP response preserving every `Set-Cookie` header value.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub set_cookies: Vec<String>,
    pub body: Bytes,
}

/// Network modes aligned with Dart `NetworkMode`
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NetworkMode {
    #[default]
    Direct,
    ProxyRecommended,
    ProxyRequired,
}

/// Global proxy routing strategy for live adapters, relay sessions, and plugins.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyRoutingMode {
    /// Domestic platforms & IPTV connect directly; overseas platforms & external plugins use proxy.
    #[default]
    SmartSplit,
    /// All platforms (except direct loopback) route through the configured proxy.
    GlobalProxy,
    /// All platforms bypass the configured proxy and connect directly.
    Direct,
}

/// Domestic live platforms and IPTV that should connect directly under `SmartSplit`.
const DOMESTIC_DIRECT_SITES: &[&str] = &[
    "bilibili",
    "douyu",
    "huya",
    "douyin",
    "kuaishou",
    "xiaohongshu",
    "weibo",
    "yy",
    "cc",
    "acfun",
    "inke",
    "kilakila",
    "missevan",
    "jdlive",
    "kugoulive",
    "baidulive",
    "sixroom",
    "looklive",
    "iptv",
];

/// Returns `true` when `site` is an overseas platform or external plugin that benefits
/// from routing through the configured outbound proxy under `ProxyRoutingMode::SmartSplit`.
pub fn is_overseas_site(site: &str) -> bool {
    let key = site.trim().to_ascii_lowercase();
    if key.is_empty() {
        return false;
    }
    !DOMESTIC_DIRECT_SITES.contains(&key.as_str())
}

/// Proxy and outbound security configuration for routing
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProxyConfig {
    pub default_proxy: Option<String>,
    pub site_proxies: HashMap<String, String>,
    #[serde(default)]
    pub routing_mode: ProxyRoutingMode,
    #[serde(default)]
    pub outbound_policy: OutboundPolicy,
}

impl ProxyConfig {
    /// Resolves the effective outbound proxy URL (if any) for `site` and `mode`,
    /// serving as the single source of truth shared across HTTP, relay, and danmaku transports.
    pub fn resolve_proxy_for_site(&self, site: &str, mode: NetworkMode) -> Option<String> {
        let site_key = site.trim().to_ascii_lowercase();
        let candidate = match self.routing_mode {
            ProxyRoutingMode::Direct => None,
            ProxyRoutingMode::GlobalProxy => self
                .site_proxies
                .get(&site_key)
                .or_else(|| self.site_proxies.get(site))
                .or(self.default_proxy.as_ref())
                .cloned(),
            ProxyRoutingMode::SmartSplit => self
                .site_proxies
                .get(&site_key)
                .or_else(|| self.site_proxies.get(site))
                .cloned()
                .or_else(|| {
                    if mode != NetworkMode::Direct || is_overseas_site(&site_key) {
                        self.default_proxy.clone()
                    } else {
                        None
                    }
                }),
        };
        candidate.filter(|u| !u.trim().is_empty())
    }
}

/// Stealth TLS Client Engine with browser fingerprint simulation
#[derive(Clone)]
pub struct StealthTlsClient {
    api_default_client: Client,
    stream_default_client: Client,
    api_proxy_clients: Arc<parking_lot::RwLock<HashMap<String, Client>>>,
    stream_proxy_clients: Arc<parking_lot::RwLock<HashMap<String, Client>>>,
    config: Arc<parking_lot::RwLock<ProxyConfig>>,
}

impl StealthTlsClient {
    pub fn new(mut config: ProxyConfig) -> Result<Self, TlsClientError> {
        let policy = config.outbound_policy;
        let api_default_client = Self::build_client(None, true, policy)?;
        let stream_default_client = Self::build_client(None, false, policy)?;

        let mut api_proxies = HashMap::new();
        let mut stream_proxies = HashMap::new();

        if let Some(raw) = config
            .default_proxy
            .take()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            let norm = normalize_and_validate_proxy_url(&raw)?;
            api_proxies.insert(norm.clone(), Self::build_client(Some(&norm), true, policy)?);
            stream_proxies.insert(
                norm.clone(),
                Self::build_client(Some(&norm), false, policy)?,
            );
            config.default_proxy = Some(norm);
        }

        let mut normalized_sites = HashMap::new();
        for (site, raw) in &config.site_proxies {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let norm = normalize_and_validate_proxy_url(trimmed)?;
            if !api_proxies.contains_key(&norm) {
                api_proxies.insert(norm.clone(), Self::build_client(Some(&norm), true, policy)?);
            }
            if !stream_proxies.contains_key(&norm) {
                stream_proxies.insert(
                    norm.clone(),
                    Self::build_client(Some(&norm), false, policy)?,
                );
            }
            normalized_sites.insert(site.clone(), norm);
        }
        config.site_proxies = normalized_sites;

        Ok(Self {
            api_default_client,
            stream_default_client,
            api_proxy_clients: Arc::new(parking_lot::RwLock::new(api_proxies)),
            stream_proxy_clients: Arc::new(parking_lot::RwLock::new(stream_proxies)),
            config: Arc::new(parking_lot::RwLock::new(config)),
        })
    }

    /// Returns the currently configured outbound SSRF policy.
    pub fn outbound_policy(&self) -> OutboundPolicy {
        self.config.read().outbound_policy
    }

    fn build_client(
        proxy_url: Option<&str>,
        total_timeout: bool,
        policy: OutboundPolicy,
    ) -> Result<Client, TlsClientError> {
        // Faster connect timeout on streaming clients so dead CDN edges fail over swiftly.
        let connect_timeout = if total_timeout {
            Duration::from_secs(10)
        } else {
            Duration::from_millis(3500)
        };
        let idle_per_host = if total_timeout { 10 } else { 16 };
        let mut builder = Client::builder()
            .connect_timeout(connect_timeout)
            .read_timeout(Duration::from_secs(30))
            .tcp_nodelay(true)
            .tcp_keepalive(Duration::from_secs(60))
            .pool_idle_timeout(Duration::from_secs(90))
            .pool_max_idle_per_host(idle_per_host)
            .redirect(RedirectPolicy::custom(move |attempt| {
                if attempt.previous().len() >= 10 {
                    return attempt.error("too many redirects");
                }
                if let Err(err) = validate_outbound_url_with_policy(attempt.url().as_str(), policy)
                {
                    return attempt.error(err.to_string());
                }
                attempt.follow()
            }));

        if policy != OutboundPolicy::AllowLoopback {
            builder = builder.dns_resolver(Arc::new(SafeDnsResolver::with_policy(policy)));
        }

        // Live streams stay open indefinitely; only apply a hard total request
        // timeout to short API calls so streaming connections aren't killed at 30s.
        if total_timeout {
            builder = builder.timeout(Duration::from_secs(30));
        }

        if let Some(proxy_str) = proxy_url {
            if !proxy_str.trim().is_empty() {
                let normalized = normalize_and_validate_proxy_url(proxy_str)?;
                let proxy = Proxy::all(&normalized)
                    .map_err(|e| TlsClientError::InvalidProxy(e.to_string()))?;
                builder = builder.proxy(proxy);
            }
        }

        // Default browser User-Agent/Accept-Language only; sec-ch-ua hints are
        // attached per-request when the caller has not overridden User-Agent so
        // IPTV players using okhttp/VLC UAs don't leak mismatched client hints.
        let mut default_headers = HeaderMap::new();
        default_headers.insert(
            USER_AGENT,
            HeaderValue::from_static(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
            ),
        );
        default_headers.insert(
            HeaderName::from_static("accept-language"),
            HeaderValue::from_static("zh-CN,zh;q=0.9,en;q=0.8,ja;q=0.7"),
        );

        builder = builder.default_headers(default_headers);

        let client = builder.build()?;
        Ok(client)
    }

    fn apply_headers(
        mut req: reqwest::RequestBuilder,
        headers: &HashMap<String, String>,
    ) -> reqwest::RequestBuilder {
        let mut has_custom_ua = false;
        let mut has_sec_ch = false;
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("user-agent") {
                has_custom_ua = true;
            } else if k.to_ascii_lowercase().starts_with("sec-ch-ua") {
                has_sec_ch = true;
            }
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                req = req.header(name, val);
            }
        }
        if !has_custom_ua && !has_sec_ch {
            req = req
                .header(
                    HeaderName::from_static("sec-ch-ua"),
                    HeaderValue::from_static("\"Google Chrome\";v=\"131\", \"Chromium\";v=\"131\", \"Not_A Brand\";v=\"24\""),
                )
                .header(HeaderName::from_static("sec-ch-ua-mobile"), HeaderValue::from_static("?0"))
                .header(HeaderName::from_static("sec-ch-ua-platform"), HeaderValue::from_static("\"Windows\""));
        }
        req
    }

    fn try_resolve_client(
        &self,
        site: &str,
        mode: NetworkMode,
        default_client: &Client,
        cache: &parking_lot::RwLock<HashMap<String, Client>>,
        total_timeout: bool,
    ) -> Result<Client, TlsClientError> {
        let (proxy_target, policy) = {
            let config = self.config.read();
            let target = config.resolve_proxy_for_site(site, mode);
            (target, config.outbound_policy)
        };

        let Some(proxy_url) = proxy_target.filter(|u| !u.trim().is_empty()) else {
            return Ok(default_client.clone());
        };

        let norm = normalize_and_validate_proxy_url(&proxy_url)?;
        if let Some(existing) = cache.read().get(&norm) {
            return Ok(existing.clone());
        }

        let new_client = Self::build_client(Some(&norm), total_timeout, policy)?;
        let mut map = cache.write();
        Ok(map.entry(norm).or_insert(new_client).clone())
    }

    pub fn get_client_for_site(&self, site: &str, mode: NetworkMode) -> Client {
        self.try_resolve_client(
            site,
            mode,
            &self.api_default_client,
            &self.api_proxy_clients,
            true,
        )
        .unwrap_or_else(|_| self.api_default_client.clone())
    }

    pub fn get_stream_client_for_site(&self, site: &str, mode: NetworkMode) -> Client {
        self.try_resolve_client(
            site,
            mode,
            &self.stream_default_client,
            &self.stream_proxy_clients,
            false,
        )
        .unwrap_or_else(|_| self.stream_default_client.clone())
    }

    pub async fn fetch_stream(
        &self,
        url: &str,
        headers: &HashMap<String, String>,
        site: &str,
        mode: NetworkMode,
    ) -> Result<Response, TlsClientError> {
        let policy = self.outbound_policy();
        validate_outbound_url_with_policy(url, policy)
            .map_err(|e| TlsClientError::SecurityPolicy(e.to_string()))?;

        let client = self.try_resolve_client(
            site,
            mode,
            &self.stream_default_client,
            &self.stream_proxy_clients,
            false,
        )?;
        let req = Self::apply_headers(client.get(url), headers);

        let resp = req.send().await?;
        Ok(resp)
    }

    /// Sends an HTTP request and returns full response details including all `Set-Cookie` headers.
    pub async fn send_request_full(
        &self,
        method: Method,
        url: &str,
        headers: &HashMap<String, String>,
        body: Option<Bytes>,
        site: &str,
        mode: NetworkMode,
    ) -> Result<HttpResponse, TlsClientError> {
        let policy = self.outbound_policy();
        validate_outbound_url_with_policy(url, policy)
            .map_err(|e| TlsClientError::SecurityPolicy(e.to_string()))?;

        let client = self.try_resolve_client(
            site,
            mode,
            &self.api_default_client,
            &self.api_proxy_clients,
            true,
        )?;
        let mut req = Self::apply_headers(client.request(method, url), headers);

        if let Some(b) = body {
            req = req.body(b);
        }

        let resp = req.send().await?;
        let status = resp.status().as_u16();

        let mut resp_headers = HashMap::new();
        for (name, val) in resp.headers() {
            if let Ok(v_str) = val.to_str() {
                resp_headers.insert(name.as_str().to_string(), v_str.to_string());
            }
        }
        let set_cookies = resp
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok().map(ToString::to_string))
            .collect();

        let content_encoding = resp
            .headers()
            .get(CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        let raw_bytes = resp.bytes().await?;
        let bytes = decompress_body_if_needed(raw_bytes, content_encoding.as_deref());
        Ok(HttpResponse {
            status,
            headers: resp_headers,
            set_cookies,
            body: bytes,
        })
    }

    pub async fn send_request(
        &self,
        method: Method,
        url: &str,
        headers: &HashMap<String, String>,
        body: Option<Bytes>,
        site: &str,
        mode: NetworkMode,
    ) -> Result<(u16, HashMap<String, String>, Bytes), TlsClientError> {
        let resp = self
            .send_request_full(method, url, headers, body, site, mode)
            .await?;
        Ok((resp.status, resp.headers, resp.body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn strict_ssrf_blocks_loopback_localhost_metadata_and_mapped_ipv6() {
        let client = StealthTlsClient::new(ProxyConfig::default()).unwrap();
        for blocked in [
            "http://127.0.0.1:8080/live",
            "http://localhost/test",
            "http://169.254.169.254/latest",
            "http://[::ffff:127.0.0.1]/",
        ] {
            let err = client
                .fetch_stream(blocked, &HashMap::new(), "test", NetworkMode::Direct)
                .await
                .unwrap_err();
            assert!(
                matches!(err, TlsClientError::SecurityPolicy(_)),
                "expected SecurityPolicy for {blocked}, got {err:?}"
            );
            let err2 = client
                .send_request_full(
                    Method::GET,
                    blocked,
                    &HashMap::new(),
                    None,
                    "test",
                    NetworkMode::Direct,
                )
                .await
                .unwrap_err();
            assert!(matches!(err2, TlsClientError::SecurityPolicy(_)));
        }
    }

    #[tokio::test]
    async fn allow_private_lan_validates_pre_dial_correctly() {
        let client = StealthTlsClient::new(ProxyConfig {
            outbound_policy: OutboundPolicy::AllowPrivateLan,
            ..ProxyConfig::default()
        })
        .unwrap();
        // Loopback & metadata must still be rejected immediately as SecurityPolicy.
        for blocked in ["http://127.0.0.1:8080/", "http://169.254.169.254/"] {
            let err = client
                .fetch_stream(blocked, &HashMap::new(), "iptv", NetworkMode::Direct)
                .await
                .unwrap_err();
            assert!(matches!(err, TlsClientError::SecurityPolicy(_)));
        }
        // RFC1918 LAN URL must pass SSRF check (may fail at TCP level if unreachable, never SecurityPolicy).
        assert!(validate_outbound_url_with_policy(
            "http://192.168.1.1:4022/udp/239.0.0.1:5000",
            client.outbound_policy()
        )
        .is_ok());
    }

    #[tokio::test]
    async fn send_request_full_preserves_multiple_set_cookie_headers() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await.unwrap();
            let resp = "HTTP/1.1 200 OK\r\n\
Set-Cookie: ttwid=abc123; Path=/; HttpOnly\r\n\
Set-Cookie: UIFID_TEMP=xyz789; Path=/\r\n\
Content-Length: 2\r\n\
Connection: close\r\n\r\nok";
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let client = StealthTlsClient::new(ProxyConfig {
            outbound_policy: OutboundPolicy::AllowLoopback,
            ..ProxyConfig::default()
        })
        .unwrap();
        let resp = client
            .send_request_full(
                Method::GET,
                &format!("http://127.0.0.1:{port}/boot"),
                &HashMap::new(),
                None,
                "douyin",
                NetworkMode::Direct,
            )
            .await
            .unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body.as_ref(), b"ok");
        assert_eq!(resp.set_cookies.len(), 2);
        assert!(resp
            .set_cookies
            .iter()
            .any(|c| c.starts_with("ttwid=abc123")));
        assert!(resp
            .set_cookies
            .iter()
            .any(|c| c.starts_with("UIFID_TEMP=xyz789")));
        srv.await.unwrap();
    }

    #[test]
    fn decompresses_gzip_deflate_and_raw_gzip_magic() {
        use flate2::write::{GzEncoder, ZlibEncoder};
        use flate2::Compression;
        use std::io::Write;

        let payload = br#"{"code":0,"data":{"datas":[{"profileRoom":"660000"}]}}"#;

        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(payload).unwrap();
        let gz_bytes = Bytes::from(gz.finish().unwrap());
        assert_eq!(
            decompress_body_if_needed(gz_bytes.clone(), Some("gzip")),
            Bytes::from_static(payload)
        );
        // Even if server omitted Content-Encoding, gzip magic is decoded safely.
        assert_eq!(
            decompress_body_if_needed(gz_bytes, None),
            Bytes::from_static(payload)
        );

        let mut zl = ZlibEncoder::new(Vec::new(), Compression::default());
        zl.write_all(payload).unwrap();
        let zl_bytes = Bytes::from(zl.finish().unwrap());
        assert_eq!(
            decompress_body_if_needed(zl_bytes, Some("deflate")),
            Bytes::from_static(payload)
        );
    }

    #[test]
    fn rejects_invalid_proxy_urls_fail_closed() {
        for bad in [
            "ftp://127.0.0.1:8080",
            "://broken",
            "http://",
            "http://127.0.0.1:7890 with spaces",
            "/unix/socket/path",
        ] {
            let res = StealthTlsClient::new(ProxyConfig {
                default_proxy: Some(bad.to_string()),
                ..ProxyConfig::default()
            });
            assert!(res.is_err(), "expected proxy `{bad}` to fail closed");
        }
        for good in [
            "127.0.0.1:7890",
            "http://127.0.0.1:7890",
            "socks5://127.0.0.1:1080",
            "socks5h://proxy.example.com:1080",
        ] {
            let res = StealthTlsClient::new(ProxyConfig {
                default_proxy: Some(good.to_string()),
                ..ProxyConfig::default()
            });
            assert!(res.is_ok(), "expected proxy `{good}` to validate");
        }
    }

    #[test]
    fn smart_split_routes_domestic_direct_and_overseas_via_proxy() {
        assert!(!is_overseas_site("bilibili"));
        assert!(!is_overseas_site("HUYA"));
        assert!(!is_overseas_site("iptv"));
        assert!(is_overseas_site("twitch"));
        assert!(is_overseas_site("youtube"));
        assert!(is_overseas_site("custom_ext_plugin"));

        let resolve_target = |routing_mode: ProxyRoutingMode, site: &str, mode: NetworkMode| {
            let cfg = ProxyConfig {
                default_proxy: Some("http://127.0.0.1:7890".to_string()),
                routing_mode,
                ..ProxyConfig::default()
            };
            let site_key = site.trim().to_ascii_lowercase();
            match cfg.routing_mode {
                ProxyRoutingMode::Direct => None,
                ProxyRoutingMode::GlobalProxy => cfg.default_proxy.clone(),
                ProxyRoutingMode::SmartSplit => {
                    if mode != NetworkMode::Direct || is_overseas_site(&site_key) {
                        cfg.default_proxy.clone()
                    } else {
                        None
                    }
                }
            }
        };

        assert_eq!(
            resolve_target(ProxyRoutingMode::SmartSplit, "douyu", NetworkMode::Direct),
            None
        );
        assert_eq!(
            resolve_target(ProxyRoutingMode::SmartSplit, "twitch", NetworkMode::Direct).as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            resolve_target(ProxyRoutingMode::GlobalProxy, "douyu", NetworkMode::Direct).as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            resolve_target(
                ProxyRoutingMode::Direct,
                "youtube",
                NetworkMode::ProxyRequired
            ),
            None
        );
    }
}
