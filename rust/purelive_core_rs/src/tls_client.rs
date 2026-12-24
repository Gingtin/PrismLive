use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use reqwest::redirect::Policy as RedirectPolicy;
use reqwest::{Client, Method, Proxy, Response};
use serde::{Deserialize, Serialize};
use thiserror::Error;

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

/// Network modes aligned with Dart `NetworkMode`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NetworkMode {
    Direct,
    ProxyRecommended,
    ProxyRequired,
}

/// Proxy configuration for routing
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProxyConfig {
    pub default_proxy: Option<String>,
    pub site_proxies: HashMap<String, String>,
    #[serde(default)]
    pub outbound_policy: OutboundPolicy,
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
    pub fn new(config: ProxyConfig) -> Result<Self, TlsClientError> {
        let policy = config.outbound_policy;
        let api_default_client = Self::build_client(None, true, policy)?;
        let stream_default_client = Self::build_client(None, false, policy)?;

        Ok(Self {
            api_default_client,
            stream_default_client,
            api_proxy_clients: Arc::new(parking_lot::RwLock::new(HashMap::new())),
            stream_proxy_clients: Arc::new(parking_lot::RwLock::new(HashMap::new())),
            config: Arc::new(parking_lot::RwLock::new(config)),
        })
    }

    fn build_client(
        proxy_url: Option<&str>,
        total_timeout: bool,
        policy: OutboundPolicy,
    ) -> Result<Client, TlsClientError> {
        let mut builder = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .tcp_keepalive(Duration::from_secs(60))
            .pool_idle_timeout(Duration::from_secs(90))
            .pool_max_idle_per_host(10)
            .redirect(RedirectPolicy::custom(move |attempt| {
                if attempt.previous().len() >= 10 {
                    return attempt.error("too many redirects");
                }
                if let Err(err) = validate_outbound_url_with_policy(attempt.url().as_str(), policy) {
                    return attempt.error(err);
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
            if !proxy_str.is_empty() {
                let normalized = if proxy_str.starts_with("socks5://")
                    || proxy_str.starts_with("socks5h://")
                    || proxy_str.starts_with("http://")
                    || proxy_str.starts_with("https://")
                {
                    proxy_str.to_string()
                } else {
                    format!("http://{}", proxy_str)
                };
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

    fn apply_headers(mut req: reqwest::RequestBuilder, headers: &HashMap<String, String>) -> reqwest::RequestBuilder {
        let mut has_custom_ua = false;
        let mut has_sec_ch = false;
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("user-agent") {
                has_custom_ua = true;
            } else if k.to_ascii_lowercase().starts_with("sec-ch-ua") {
                has_sec_ch = true;
            }
            if let (Ok(name), Ok(val)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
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

    fn resolve_client(
        &self,
        site: &str,
        mode: NetworkMode,
        default_client: &Client,
        cache: &parking_lot::RwLock<HashMap<String, Client>>,
        total_timeout: bool,
    ) -> Client {
        let (proxy_target, policy) = {
            let config = self.config.read();
            let target = match mode {
                NetworkMode::Direct => None,
                NetworkMode::ProxyRecommended | NetworkMode::ProxyRequired => config
                    .site_proxies
                    .get(site)
                    .or(config.default_proxy.as_ref())
                    .cloned(),
            };
            (target, config.outbound_policy)
        };

        let Some(proxy_url) = proxy_target.filter(|u| !u.is_empty()) else {
            return default_client.clone();
        };

        // Fast-path read lock for cached proxy clients.
        if let Some(existing) = cache.read().get(&proxy_url) {
            return existing.clone();
        }

        let Ok(new_client) = Self::build_client(Some(&proxy_url), total_timeout, policy) else {
            return default_client.clone();
        };

        let mut map = cache.write();
        map.entry(proxy_url).or_insert(new_client).clone()
    }

    pub fn get_client_for_site(&self, site: &str, mode: NetworkMode) -> Client {
        self.resolve_client(
            site,
            mode,
            &self.api_default_client,
            &self.api_proxy_clients,
            true,
        )
    }

    pub fn get_stream_client_for_site(&self, site: &str, mode: NetworkMode) -> Client {
        self.resolve_client(
            site,
            mode,
            &self.stream_default_client,
            &self.stream_proxy_clients,
            false,
        )
    }

    pub async fn fetch_stream(
        &self,
        url: &str,
        headers: &HashMap<String, String>,
        site: &str,
        mode: NetworkMode,
    ) -> Result<Response, TlsClientError> {
        let policy = self.config.read().outbound_policy;
        validate_outbound_url_with_policy(url, policy).map_err(TlsClientError::SecurityPolicy)?;

        let client = self.get_stream_client_for_site(site, mode);
        let req = Self::apply_headers(client.get(url), headers);

        let resp = req.send().await?;
        Ok(resp)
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
        let policy = self.config.read().outbound_policy;
        validate_outbound_url_with_policy(url, policy).map_err(TlsClientError::SecurityPolicy)?;

        let client = self.get_client_for_site(site, mode);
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

        let bytes = resp.bytes().await?;
        Ok((status, resp_headers, bytes))
    }
}
