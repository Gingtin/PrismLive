//! Live async WebSocket danmaku client supporting Bilibili (v3 Brotli), Douyu (STT),
//! and Twitch (IRCv3) with SSRF validation, heartbeats, exponential backoff rotation,
//! and cancellation-aware shutdown.

use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use prism_core_types::{DanmakuEndpoint, DanmakuEvent, PrismError, PrismResult};
use prism_net::is_overseas_site;
use prism_net::ssrf::{validate_outbound_url_with_policy, OutboundPolicy};
use prism_net::tls_client::{NetworkMode, ProxyConfig, StealthTlsClient};
use reqwest::Method;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{client_async_tls_with_config, connect_async_with_config};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::pipeline::{DanmakuPipeline, PipelineStats};
use crate::protocol::{
    acfun, baidulive, bigo, bilibili, cc, chzzk, douyin, douyu, fc2live, huya, jdlive, kick,
    kilakila, kuaishou, kugoulive, looklive, missevan, niconico, pandalive, picarto, seventeenlive,
    showroom, sixroom, soop, steambroadcast, twitcasting, twitch, wire, xiaohongshu, youtube, yy,
};

/// Handle owning a background WebSocket danmaku ingestion task.
pub struct LiveDanmakuHandle {
    pipeline: Arc<Mutex<DanmakuPipeline>>,
    last_error: Arc<Mutex<Option<String>>>,
    cancel: CancellationToken,
}

impl LiveDanmakuHandle {
    /// Validates every endpoint URL against `outbound_policy` BEFORE spawning and starts
    /// the background WebSocket session wired to `parent_cancel` (e.g. mobile pause token).
    pub fn spawn(
        endpoint: DanmakuEndpoint,
        outbound_policy: OutboundPolicy,
        parent_cancel: CancellationToken,
        chat_cap: usize,
        priority_cap: usize,
        dedup_window: usize,
        rt: &Handle,
    ) -> PrismResult<Self> {
        Self::spawn_with_proxy(
            endpoint,
            ProxyConfig {
                outbound_policy,
                ..ProxyConfig::default()
            },
            parent_cancel,
            chat_cap,
            priority_cap,
            dedup_window,
            rt,
        )
    }

    /// Spawns a background danmaku worker honoring `proxy_config` (`default_proxy`,
    /// `routing_mode`, `site_proxies`, and `outbound_policy`) for both HTTP polling
    /// and WebSocket (HTTP CONNECT / SOCKS5) connections.
    pub fn spawn_with_proxy(
        endpoint: DanmakuEndpoint,
        proxy_config: ProxyConfig,
        parent_cancel: CancellationToken,
        chat_cap: usize,
        priority_cap: usize,
        dedup_window: usize,
        rt: &Handle,
    ) -> PrismResult<Self> {
        if endpoint.urls.is_empty() {
            return Err(PrismError::InvalidArgument(
                "danmaku endpoint has no URLs".to_string(),
            ));
        }
        for url in &endpoint.urls {
            validate_outbound_url_with_policy(url, proxy_config.outbound_policy)?;
        }

        let pipeline = Arc::new(Mutex::new(DanmakuPipeline::new(
            chat_cap,
            priority_cap,
            dedup_window,
        )));
        let last_error = Arc::new(Mutex::new(None));
        let cancel = parent_cancel.child_token();
        let worker_pipe = Arc::clone(&pipeline);
        let worker_err = Arc::clone(&last_error);
        let worker_cancel = cancel.clone();

        rt.spawn(async move {
            run_danmaku_loop(
                endpoint,
                proxy_config,
                worker_pipe,
                worker_err,
                worker_cancel,
            )
            .await;
        });

        Ok(Self {
            pipeline,
            last_error,
            cancel,
        })
    }

    /// Drains up to `max_batch` prioritized events for a single UI frame tick.
    pub fn drain_frame_batch(&self, max_batch: usize) -> Vec<DanmakuEvent> {
        self.pipeline.lock().drain_frame_batch(max_batch)
    }

    /// Returns cumulative ingestion/dedup/drop statistics.
    pub fn stats(&self) -> PipelineStats {
        self.pipeline.lock().stats()
    }

    /// Returns the most recent connection or frame-decode error, if any.
    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().clone()
    }

    /// Stops the background WebSocket task promptly.
    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

impl Drop for LiveDanmakuHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

async fn run_danmaku_loop(
    endpoint: DanmakuEndpoint,
    proxy_config: ProxyConfig,
    pipeline: Arc<Mutex<DanmakuPipeline>>,
    last_error: Arc<Mutex<Option<String>>>,
    cancel: CancellationToken,
) {
    let platform = endpoint.platform_id.trim().to_ascii_lowercase();
    if platform == "youtube" {
        run_youtube_poll_loop(endpoint, proxy_config, pipeline, last_error, cancel).await;
        info!("Danmaku worker `youtube` stopped cleanly");
        return;
    }
    if platform == "kuaishou" {
        run_kuaishou_poll_loop(endpoint, proxy_config, pipeline, last_error, cancel).await;
        info!("Danmaku worker `kuaishou` stopped cleanly");
        return;
    }
    if platform == "baidulive" {
        run_baidulive_poll_loop(endpoint, proxy_config, pipeline, last_error, cancel).await;
        info!("Danmaku worker `baidulive` stopped cleanly");
        return;
    }
    if platform == "steambroadcast" {
        run_steambroadcast_poll_loop(endpoint, proxy_config, pipeline, last_error, cancel).await;
        info!("Danmaku worker `steambroadcast` stopped cleanly");
        return;
    }
    if platform == "niconico" {
        run_niconico_poll_loop(endpoint, proxy_config, pipeline, last_error, cancel).await;
        info!("Danmaku worker `niconico` stopped cleanly");
        return;
    }
    let mut url_idx = 0usize;
    let mut backoff = Duration::from_secs(1);

    loop {
        if cancel.is_cancelled() {
            break;
        }
        let target_url = match endpoint.urls.get(url_idx % endpoint.urls.len()) {
            Some(u) => u.as_str(),
            None => break,
        };
        url_idx = url_idx.wrapping_add(1);

        if let Err(err) =
            validate_outbound_url_with_policy(target_url, proxy_config.outbound_policy)
        {
            let msg = format!("SSRF check blocked `{target_url}`: {err}");
            warn!("Danmaku {msg}");
            *last_error.lock() = Some(msg);
            break;
        }

        match connect_and_pump(
            &platform,
            &endpoint,
            target_url,
            &proxy_config,
            &pipeline,
            &last_error,
            &cancel,
        )
        .await
        {
            Ok(()) => {
                backoff = Duration::from_secs(1);
                if cancel.is_cancelled() {
                    break;
                }
            }
            Err(err) => {
                let msg = format!("{target_url}: {err}");
                warn!("Danmaku session `{platform}` on {msg}");
                *last_error.lock() = Some(msg);
            }
        }

        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = tokio::time::sleep(backoff) => {
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        }
    }
    info!("Danmaku worker `{platform}` stopped cleanly");
}

async fn run_kuaishou_poll_loop(
    endpoint: DanmakuEndpoint,
    proxy_config: ProxyConfig,
    pipeline: Arc<Mutex<DanmakuPipeline>>,
    last_error: Arc<Mutex<Option<String>>>,
    cancel: CancellationToken,
) {
    let client = match StealthTlsClient::new(proxy_config) {
        Ok(c) => c,
        Err(err) => {
            *last_error.lock() = Some(format!("kuaishou http client init failed: {err}"));
            return;
        }
    };
    let headers: std::collections::HashMap<String, String> = endpoint
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut cursor = String::new();
    while !cancel.is_cancelled() {
        let mut delay = Duration::from_secs(3);
        let mut ok_once = false;
        for base in &endpoint.urls {
            let url = if cursor.is_empty() {
                format!("{base}?liveStreamId={}", endpoint.room_id)
            } else {
                format!("{base}?liveStreamId={}&cursor={cursor}", endpoint.room_id)
            };
            let resp = tokio::select! {
                _ = cancel.cancelled() => return,
                res = client.send_request_full(Method::GET, &url, &headers, None, "kuaishou", NetworkMode::Direct) => res,
            };
            match resp {
                Ok(r) => match String::from_utf8(r.body.to_vec()) {
                    Ok(text) => match kuaishou::parse_feed_batch(&text) {
                        Ok((evs, next_cur, secs)) => {
                            if let Some(c) = next_cur {
                                cursor = c;
                            }
                            let mut pipe = pipeline.lock();
                            for ev in evs {
                                pipe.push_event(ev);
                            }
                            delay = Duration::from_secs(secs);
                            ok_once = true;
                            break;
                        }
                        Err(e) => *last_error.lock() = Some(e),
                    },
                    Err(e) => *last_error.lock() = Some(format!("kuaishou invalid UTF-8: {e}")),
                },
                Err(e) => *last_error.lock() = Some(format!("kuaishou feed failed: {e}")),
            }
        }
        if !ok_once {
            delay = Duration::from_secs(3);
        }
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = tokio::time::sleep(delay) => {}
        }
    }
}

async fn run_youtube_poll_loop(
    endpoint: DanmakuEndpoint,
    proxy_config: ProxyConfig,
    pipeline: Arc<Mutex<DanmakuPipeline>>,
    last_error: Arc<Mutex<Option<String>>>,
    cancel: CancellationToken,
) {
    let client = match StealthTlsClient::new(proxy_config) {
        Ok(c) => c,
        Err(err) => {
            *last_error.lock() = Some(format!("youtube http client init failed: {err}"));
            return;
        }
    };
    let next_url = if endpoint.buvid.is_empty() {
        "https://www.youtube.com/youtubei/v1/next?prettyPrint=false".to_string()
    } else {
        endpoint.buvid.clone()
    };
    let chat_url = endpoint.urls[0].clone();
    let headers: std::collections::HashMap<String, String> = endpoint
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let web_ctx = json!({
        "client": {
            "clientName": "WEB",
            "clientVersion": "2.20260925.01.00",
            "hl": "en",
            "gl": "US"
        }
    });
    let next_body = json!({ "context": web_ctx, "videoId": endpoint.room_id }).to_string();
    let next_resp = tokio::select! {
        _ = cancel.cancelled() => return,
        res = client.send_request_full(Method::POST, &next_url, &headers, Some(Bytes::from(next_body)), "youtube", NetworkMode::ProxyRecommended) => res,
    };
    let mut continuation = match next_resp {
        Ok(resp) => match String::from_utf8(resp.body.to_vec()) {
            Ok(text) => match youtube::parse_next_continuation(&text) {
                Ok(Some(tok)) => tok,
                Ok(None) => {
                    *last_error.lock() = Some(
                        "youtube live chat unavailable or disabled for this video".to_string(),
                    );
                    return;
                }
                Err(err) => {
                    *last_error.lock() = Some(err.to_string());
                    return;
                }
            },
            Err(err) => {
                *last_error.lock() = Some(format!("youtube next invalid UTF-8: {err}"));
                return;
            }
        },
        Err(err) => {
            *last_error.lock() = Some(format!("youtube next failed: {err}"));
            return;
        }
    };

    while !cancel.is_cancelled() {
        let poll_body = json!({ "context": web_ctx, "continuation": continuation }).to_string();
        let resp = tokio::select! {
            _ = cancel.cancelled() => break,
            res = client.send_request_full(Method::POST, &chat_url, &headers, Some(Bytes::from(poll_body)), "youtube", NetworkMode::ProxyRecommended) => res,
        };
        let delay = match resp {
            Ok(r) => match String::from_utf8(r.body.to_vec()) {
                Ok(text) => match youtube::parse_live_chat_poll(&text) {
                    Ok((events, next_tok, timeout_ms)) => {
                        for ev in events {
                            pipeline.lock().push_event(ev);
                        }
                        match next_tok {
                            Some(tok) => continuation = tok,
                            None => break,
                        }
                        Duration::from_millis(timeout_ms.unwrap_or(5000).clamp(1000, 5000))
                    }
                    Err(err) => {
                        *last_error.lock() = Some(err.to_string());
                        Duration::from_secs(3)
                    }
                },
                Err(err) => {
                    *last_error.lock() = Some(format!("youtube chat invalid UTF-8: {err}"));
                    Duration::from_secs(3)
                }
            },
            Err(err) => {
                *last_error.lock() = Some(format!("youtube chat poll failed: {err}"));
                Duration::from_secs(3)
            }
        };
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = tokio::time::sleep(delay) => {}
        }
    }
}

async fn run_baidulive_poll_loop(
    endpoint: DanmakuEndpoint,
    proxy_config: ProxyConfig,
    pipeline: Arc<Mutex<DanmakuPipeline>>,
    last_error: Arc<Mutex<Option<String>>>,
    cancel: CancellationToken,
) {
    let outbound_policy = proxy_config.outbound_policy;
    let client = match StealthTlsClient::new(proxy_config) {
        Ok(c) => c,
        Err(err) => {
            *last_error.lock() = Some(format!("baidulive http client init failed: {err}"));
            return;
        }
    };
    let headers = http_headers_from_endpoint(&endpoint);
    let mut seen = std::collections::VecDeque::<String>::new();
    let mut seen_set = std::collections::HashSet::<String>::new();
    while !cancel.is_cancelled() {
        let playlist_url = &endpoint.urls[0];
        let resp = tokio::select! {
            _ = cancel.cancelled() => return,
            res = client.send_request_full(Method::GET, playlist_url, &headers, None, "baidulive", NetworkMode::Direct) => res,
        };
        let mut ended = false;
        match resp {
            Ok(r) => {
                let text = String::from_utf8_lossy(&r.body).into_owned();
                match baidulive::parse_playlist(&text, playlist_url) {
                    Ok(segs) => {
                        for seg_url in segs {
                            let s = seg_url.to_string();
                            if seen_set.contains(&s) {
                                continue;
                            }
                            if validate_outbound_url_with_policy(&s, outbound_policy).is_err() {
                                continue;
                            }
                            let seg_resp = tokio::select! {
                                _ = cancel.cancelled() => return,
                                res = client.send_request_full(Method::GET, &s, &headers, None, "baidulive", NetworkMode::Direct) => res,
                            };
                            if let Ok(sr) = seg_resp {
                                if sr.status == 200 {
                                    match baidulive::parse_segment(&sr.body, &endpoint.room_id) {
                                        Ok((evs, is_end)) => {
                                            if is_end {
                                                ended = true;
                                            }
                                            let mut pipe = pipeline.lock();
                                            for ev in evs {
                                                pipe.push_event(ev);
                                            }
                                        }
                                        Err(e) => *last_error.lock() = Some(e.to_string()),
                                    }
                                    seen_set.insert(s.clone());
                                    seen.push_back(s);
                                    if seen.len() > 256 {
                                        if let Some(old) = seen.pop_front() {
                                            seen_set.remove(&old);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => *last_error.lock() = Some(e.to_string()),
                }
            }
            Err(e) => *last_error.lock() = Some(format!("baidulive playlist failed: {e}")),
        }
        if ended {
            break;
        }
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
    }
}

async fn run_steambroadcast_poll_loop(
    endpoint: DanmakuEndpoint,
    proxy_config: ProxyConfig,
    pipeline: Arc<Mutex<DanmakuPipeline>>,
    last_error: Arc<Mutex<Option<String>>>,
    cancel: CancellationToken,
) {
    let outbound_policy = proxy_config.outbound_policy;
    let client = match StealthTlsClient::new(proxy_config) {
        Ok(c) => c,
        Err(err) => {
            *last_error.lock() = Some(format!("steambroadcast http client init failed: {err}"));
            return;
        }
    };
    let headers = http_headers_from_endpoint(&endpoint);
    let info_url = endpoint.urls[0].clone();
    let info_resp = tokio::select! {
        _ = cancel.cancelled() => return,
        res = client.send_request_full(Method::GET, &info_url, &headers, None, "steambroadcast", NetworkMode::ProxyRecommended) => res,
    };
    let template = match info_resp {
        Ok(r) => match steambroadcast::parse_chat_info(&String::from_utf8_lossy(&r.body)) {
            Ok(t) => t,
            Err(e) => {
                *last_error.lock() = Some(e.to_string());
                return;
            }
        },
        Err(e) => {
            *last_error.lock() = Some(format!("steambroadcast getchatinfo failed: {e}"));
            return;
        }
    };
    let mut cursor = 0u64;
    while !cancel.is_cancelled() {
        let url = steambroadcast::window_url(&template, cursor);
        if let Err(err) = validate_outbound_url_with_policy(&url, outbound_policy) {
            *last_error.lock() = Some(format!("steambroadcast window blocked: {err}"));
            return;
        }
        let resp = tokio::select! {
            _ = cancel.cancelled() => break,
            res = client.send_request_full(Method::GET, &url, &headers, None, "steambroadcast", NetworkMode::ProxyRecommended) => res,
        };
        let delay = match resp {
            Ok(r) => match steambroadcast::parse_window(&String::from_utf8_lossy(&r.body)) {
                Ok((evs, next, delay_ms)) => {
                    cursor = next;
                    let mut pipe = pipeline.lock();
                    for ev in evs {
                        pipe.push_event(ev);
                    }
                    Duration::from_millis(delay_ms)
                }
                Err(e) => {
                    *last_error.lock() = Some(e.to_string());
                    Duration::from_secs(5)
                }
            },
            Err(e) => {
                *last_error.lock() = Some(format!("steambroadcast window failed: {e}"));
                Duration::from_secs(5)
            }
        };
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = tokio::time::sleep(delay) => {}
        }
    }
}

async fn run_niconico_poll_loop(
    endpoint: DanmakuEndpoint,
    proxy_config: ProxyConfig,
    pipeline: Arc<Mutex<DanmakuPipeline>>,
    last_error: Arc<Mutex<Option<String>>>,
    cancel: CancellationToken,
) {
    let outbound_policy = proxy_config.outbound_policy;
    let client = match StealthTlsClient::new(proxy_config) {
        Ok(c) => Arc::new(c),
        Err(err) => {
            *last_error.lock() = Some(format!("niconico http client init failed: {err}"));
            return;
        }
    };
    let headers = http_headers_from_endpoint(&endpoint);
    let base_view = endpoint.urls[0].clone();
    let mut at = "now".to_string();
    let mut seen = std::collections::HashSet::<String>::new();
    while !cancel.is_cancelled() {
        let url = niconico::view_url(&base_view, &at);
        if !niconico::is_comment_server(&url) {
            *last_error.lock() = Some("niconico view url rejected".to_string());
            return;
        }
        if let Err(err) = validate_outbound_url_with_policy(&url, outbound_policy) {
            *last_error.lock() = Some(format!("niconico view blocked: {err}"));
            return;
        }
        let resp = tokio::select! {
            _ = cancel.cancelled() => return,
            res = client.fetch_stream(&url, &headers, "niconico", NetworkMode::ProxyRecommended) => res,
        };
        let mut next_at: Option<u64> = None;
        match resp {
            Ok(mut stream_resp) if stream_resp.status().is_success() => {
                let mut reader = niconico::DelimitedReader::new();
                loop {
                    let chunk_res = tokio::select! {
                        _ = cancel.cancelled() => return,
                        c = stream_resp.chunk() => c,
                    };
                    let Ok(Some(bytes)) = chunk_res else {
                        break;
                    };
                    let Ok(frames) = reader.push(&bytes) else {
                        break;
                    };
                    for f in frames {
                        if let Ok(entry) = niconico::parse_view_entry(&f) {
                            match entry {
                                niconico::NiconicoViewEntry::Next(n) => next_at = Some(n),
                                niconico::NiconicoViewEntry::Segment(win) => {
                                    if seen.contains(&win.uri)
                                        || validate_outbound_url_with_policy(
                                            &win.uri,
                                            outbound_policy,
                                        )
                                        .is_err()
                                    {
                                        continue;
                                    }
                                    seen.insert(win.uri.clone());
                                    if seen.len() > 128 {
                                        seen.clear();
                                    }
                                    let seg_client = Arc::clone(&client);
                                    let seg_headers = headers.clone();
                                    let seg_pipe = Arc::clone(&pipeline);
                                    let seg_cancel = cancel.clone();
                                    let seg_uri = win.uri;
                                    tokio::spawn(async move {
                                        let w_resp = tokio::select! {
                                            _ = seg_cancel.cancelled() => return,
                                            res = seg_client.fetch_stream(&seg_uri, &seg_headers, "niconico", NetworkMode::ProxyRecommended) => res,
                                        };
                                        let Ok(mut wr) = w_resp else {
                                            return;
                                        };
                                        if !wr.status().is_success() {
                                            return;
                                        }
                                        let mut wrd = niconico::DelimitedReader::new();
                                        loop {
                                            let next_chunk = tokio::select! {
                                                _ = seg_cancel.cancelled() => return,
                                                c = wr.chunk() => c,
                                            };
                                            let Ok(Some(wb)) = next_chunk else {
                                                break;
                                            };
                                            if let Ok(msgs) = wrd.push(&wb) {
                                                let mut pipe = seg_pipe.lock();
                                                for m in msgs {
                                                    if let Ok((evs, is_end)) =
                                                        niconico::decode_chunked_message(&m)
                                                    {
                                                        for ev in evs {
                                                            pipe.push_event(ev);
                                                        }
                                                        if is_end {
                                                            seg_cancel.cancel();
                                                            return;
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    });
                                }
                                niconico::NiconicoViewEntry::Other => {}
                            }
                        }
                    }
                }
            }
            Ok(r) => {
                *last_error.lock() = Some(format!("niconico view HTTP {}", r.status().as_u16()))
            }
            Err(e) => *last_error.lock() = Some(format!("niconico view failed: {e}")),
        }
        if let Some(n) = next_at {
            at = n.to_string();
        }
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
}

fn http_headers_from_endpoint(
    endpoint: &DanmakuEndpoint,
) -> std::collections::HashMap<String, String> {
    endpoint
        .headers
        .iter()
        .filter(|(k, _)| !k.to_ascii_lowercase().starts_with("x-prism-"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn prism_meta<'a>(endpoint: &'a DanmakuEndpoint, key: &str) -> &'a str {
    endpoint
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
        .unwrap_or("")
}

fn percent_decode_proxy_auth(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Dials a TCP tunnel to `target_host:target_port` via an HTTP CONNECT or SOCKS5/SOCKS5H proxy.
async fn dial_tcp_via_proxy(
    proxy_url: &str,
    target_host: &str,
    target_port: u16,
) -> PrismResult<TcpStream> {
    let parsed = url::Url::parse(proxy_url)
        .map_err(|e| PrismError::InvalidArgument(format!("invalid proxy URL: {e}")))?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    let proxy_host = parsed
        .host_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PrismError::InvalidArgument("proxy URL missing host".to_string()))?;
    let default_port = match scheme.as_str() {
        "http" | "https" => 8080,
        "socks5" | "socks5h" => 1080,
        other => {
            return Err(PrismError::InvalidArgument(format!(
                "unsupported proxy scheme `{other}` for danmaku WebSocket"
            )));
        }
    };
    let proxy_port = parsed.port().unwrap_or(default_port);
    let proxy_addr = if proxy_host.contains(':') && !proxy_host.starts_with('[') {
        format!("[{proxy_host}]:{proxy_port}")
    } else {
        format!("{proxy_host}:{proxy_port}")
    };

    let mut stream = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&proxy_addr))
        .await
        .map_err(|_| PrismError::Network(format!("proxy connect timeout ({proxy_addr})")))?
        .map_err(|e| PrismError::Network(format!("proxy connect failed ({proxy_addr}): {e}")))?;

    let user = if !parsed.username().is_empty() {
        Some(percent_decode_proxy_auth(parsed.username()))
    } else {
        None
    };
    let pass = parsed.password().map(percent_decode_proxy_auth);

    let handshake = async {
        match scheme.as_str() {
            "http" | "https" => {
                let target_authority = if target_host.contains(':') && !target_host.starts_with('[')
                {
                    format!("[{target_host}]:{target_port}")
                } else {
                    format!("{target_host}:{target_port}")
                };
                let mut req_buf = format!(
                    "CONNECT {target_authority} HTTP/1.1\r\nHost: {target_authority}\r\nProxy-Connection: keep-alive\r\n"
                );
                if let Some(ref u) = user {
                    let creds = format!("{u}:{}", pass.as_deref().unwrap_or(""));
                    req_buf.push_str(&format!(
                        "Proxy-Authorization: Basic {}\r\n",
                        BASE64_STD.encode(creds.as_bytes())
                    ));
                }
                req_buf.push_str("\r\n");
                stream
                    .write_all(req_buf.as_bytes())
                    .await
                    .map_err(|e| PrismError::Network(format!("HTTP CONNECT write failed: {e}")))?;

                let mut resp = Vec::with_capacity(256);
                let mut byte = [0u8; 1];
                while resp.len() < 8192 {
                    let n = stream.read(&mut byte).await.map_err(|e| {
                        PrismError::Network(format!("HTTP CONNECT read failed: {e}"))
                    })?;
                    if n == 0 {
                        return Err(PrismError::Network(
                            "HTTP CONNECT proxy closed connection".to_string(),
                        ));
                    }
                    resp.push(byte[0]);
                    if resp.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&resp);
                let status_line = head.lines().next().unwrap_or("");
                let code = status_line
                    .split_whitespace()
                    .nth(1)
                    .and_then(|s| s.parse::<u16>().ok())
                    .unwrap_or(0);
                if !(200..300).contains(&code) {
                    return Err(PrismError::Network(format!(
                        "HTTP CONNECT rejected: {status_line}"
                    )));
                }
                Ok(())
            }
            "socks5" | "socks5h" => {
                let has_auth = user.is_some();
                if has_auth {
                    stream.write_all(&[0x05, 0x02, 0x00, 0x02]).await
                } else {
                    stream.write_all(&[0x05, 0x01, 0x00]).await
                }
                .map_err(|e| PrismError::Network(format!("SOCKS5 greeting write failed: {e}")))?;

                let mut method_resp = [0u8; 2];
                stream.read_exact(&mut method_resp).await.map_err(|e| {
                    PrismError::Network(format!("SOCKS5 greeting read failed: {e}"))
                })?;
                if method_resp[0] != 0x05 {
                    return Err(PrismError::Network(
                        "invalid SOCKS5 version reply".to_string(),
                    ));
                }
                match method_resp[1] {
                    0x00 => {}
                    0x02 => {
                        let u = user.as_deref().unwrap_or("").as_bytes();
                        let p = pass.as_deref().unwrap_or("").as_bytes();
                        if u.len() > 255 || p.len() > 255 {
                            return Err(PrismError::InvalidArgument(
                                "SOCKS5 credentials exceed 255 bytes".to_string(),
                            ));
                        }
                        let mut auth = Vec::with_capacity(3 + u.len() + p.len());
                        auth.push(0x01);
                        auth.push(u.len() as u8);
                        auth.extend_from_slice(u);
                        auth.push(p.len() as u8);
                        auth.extend_from_slice(p);
                        stream.write_all(&auth).await.map_err(|e| {
                            PrismError::Network(format!("SOCKS5 auth write failed: {e}"))
                        })?;
                        let mut auth_resp = [0u8; 2];
                        stream.read_exact(&mut auth_resp).await.map_err(|e| {
                            PrismError::Network(format!("SOCKS5 auth read failed: {e}"))
                        })?;
                        if auth_resp[1] != 0x00 {
                            return Err(PrismError::Network(
                                "SOCKS5 username/password authentication rejected".to_string(),
                            ));
                        }
                    }
                    _ => {
                        return Err(PrismError::Network(
                            "SOCKS5 proxy rejected authentication methods".to_string(),
                        ));
                    }
                }

                let host_clean = target_host.trim_start_matches('[').trim_end_matches(']');
                let host_bytes = host_clean.as_bytes();
                if host_bytes.is_empty() || host_bytes.len() > 255 {
                    return Err(PrismError::InvalidArgument(
                        "SOCKS5 target host length invalid".to_string(),
                    ));
                }
                let mut req_pkt = Vec::with_capacity(7 + host_bytes.len());
                req_pkt.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
                req_pkt.extend_from_slice(host_bytes);
                req_pkt.extend_from_slice(&target_port.to_be_bytes());
                stream.write_all(&req_pkt).await.map_err(|e| {
                    PrismError::Network(format!("SOCKS5 CONNECT write failed: {e}"))
                })?;

                let mut head = [0u8; 4];
                stream
                    .read_exact(&mut head)
                    .await
                    .map_err(|e| PrismError::Network(format!("SOCKS5 CONNECT read failed: {e}")))?;
                if head[0] != 0x05 || head[1] != 0x00 {
                    return Err(PrismError::Network(format!(
                        "SOCKS5 CONNECT failed with code 0x{:02x}",
                        head[1]
                    )));
                }
                match head[3] {
                    0x01 => {
                        let mut skip = [0u8; 6];
                        let _ = stream.read_exact(&mut skip).await.map_err(|e| {
                            PrismError::Network(format!("SOCKS5 IPv4 reply read failed: {e}"))
                        })?;
                    }
                    0x04 => {
                        let mut skip = [0u8; 18];
                        let _ = stream.read_exact(&mut skip).await.map_err(|e| {
                            PrismError::Network(format!("SOCKS5 IPv6 reply read failed: {e}"))
                        })?;
                    }
                    0x03 => {
                        let mut len_b = [0u8; 1];
                        let _ = stream.read_exact(&mut len_b).await.map_err(|e| {
                            PrismError::Network(format!("SOCKS5 domain len read failed: {e}"))
                        })?;
                        let mut skip = vec![0u8; usize::from(len_b[0]) + 2];
                        let _ = stream.read_exact(&mut skip).await.map_err(|e| {
                            PrismError::Network(format!("SOCKS5 domain reply read failed: {e}"))
                        })?;
                    }
                    other => {
                        return Err(PrismError::Network(format!(
                            "SOCKS5 reply returned unknown ATYP 0x{other:02x}"
                        )));
                    }
                }
                Ok(())
            }
            other => Err(PrismError::InvalidArgument(format!(
                "unsupported proxy scheme `{other}`"
            ))),
        }
    };

    tokio::time::timeout(Duration::from_secs(10), handshake)
        .await
        .map_err(|_| PrismError::Network(format!("proxy handshake timeout ({proxy_addr})")))??;
    Ok(stream)
}

async fn connect_and_pump(
    platform: &str,
    endpoint: &DanmakuEndpoint,
    target_url: &str,
    proxy_config: &ProxyConfig,
    pipeline: &Arc<Mutex<DanmakuPipeline>>,
    last_error: &Arc<Mutex<Option<String>>>,
    cancel: &CancellationToken,
) -> PrismResult<()> {
    let outbound_policy = proxy_config.outbound_policy;
    let http_client = || StealthTlsClient::new(proxy_config.clone());
    let req_headers = http_headers_from_endpoint(endpoint);
    let mut resolved_url = target_url.to_string();
    let mut jd_mask_key: Option<String> = None;
    let mut bigo_visitor: Option<bigo::BigoVisitor> = None;
    let mut bigo_answered = false;
    let mut bigo_login_sent = false;
    let mut sixroom_uid = String::new();
    let mut kugou_token = endpoint.token.clone();
    let mut look_guest: Option<looklive::LookGuest> = None;
    let mut look_serial = 1u64;
    let mut cc_visitor = String::new();
    let mut acfun_link: Option<acfun::AcfunLink> = None;
    let mut acfun_tickets: Vec<String> = Vec::new();
    let mut acfun_hb_count = 0u64;
    let mut yy_session: Option<yy::YySession> = None;

    match platform {
        "twitcasting" => {
            if resolved_url.starts_with("https://") {
                let c = http_client()?;
                let body = format!("movie_id={}", endpoint.room_id);
                let mut h = req_headers.clone();
                h.entry("content-type".to_string())
                    .or_insert_with(|| "application/x-www-form-urlencoded".to_string());
                let resp = c
                    .send_request_full(
                        Method::POST,
                        &resolved_url,
                        &h,
                        Some(Bytes::from(body)),
                        "twitcasting",
                        NetworkMode::ProxyRecommended,
                    )
                    .await?;
                resolved_url =
                    twitcasting::parse_pubsub_ws_url(&String::from_utf8_lossy(&resp.body))?;
            }
        }
        "jdlive" => {
            if resolved_url.starts_with("https://") {
                let c = http_client()?;
                let nonce = jdlive::random_nonce();
                let form = jdlive::build_auth_form(&endpoint.room_id, wire::now_ms(), &nonce)?;
                let mut h = req_headers.clone();
                h.insert(
                    "content-type".to_string(),
                    "application/x-www-form-urlencoded".to_string(),
                );
                let resp = c
                    .send_request_full(
                        Method::POST,
                        &resolved_url,
                        &h,
                        Some(Bytes::from(form)),
                        "jdlive",
                        NetworkMode::Direct,
                    )
                    .await?;
                let auth = jdlive::parse_auth_response(&String::from_utf8_lossy(&resp.body))?;
                jd_mask_key = auth.mask_key;
                resolved_url = auth.socket_url;
            }
        }
        "sixroom" => {
            sixroom_uid = prism_meta(endpoint, "x-prism-sixroom-uid").to_string();
            if sixroom_uid.is_empty() && endpoint.uid > 0 {
                sixroom_uid = endpoint.uid.to_string();
            }
            if resolved_url.starts_with("https://") {
                let c = http_client()?;
                let resp = c
                    .send_request_full(
                        Method::GET,
                        &resolved_url,
                        &req_headers,
                        None,
                        "sixroom",
                        NetworkMode::Direct,
                    )
                    .await?;
                let servers = sixroom::parse_chat_servers(&String::from_utf8_lossy(&resp.body))?;
                resolved_url = servers[0].clone();
            }
        }
        "bigo" => {
            let c = http_client()?;
            let dev = bigo::make_device_id();
            let mut h = req_headers.clone();
            h.insert(
                "content-type".to_string(),
                "application/x-www-form-urlencoded; charset=UTF-8".to_string(),
            );
            let resp = c
                .send_request_full(
                    Method::POST,
                    bigo::LINK_URL,
                    &h,
                    Some(Bytes::from(format!("deviceId={dev}"))),
                    "bigo",
                    NetworkMode::ProxyRecommended,
                )
                .await?;
            bigo_visitor = Some(bigo::parse_visitor(
                &String::from_utf8_lossy(&resp.body),
                &dev,
            )?);
        }
        "seventeenlive" => {
            if !resolved_url.contains("access_token=") {
                let c = http_client()?;
                let mut h = req_headers.clone();
                h.insert("content-type".to_string(), "application/json".to_string());
                let resp = c
                    .send_request_full(
                        Method::POST,
                        seventeenlive::AUTH_URL,
                        &h,
                        Some(Bytes::from_static(b"{}")),
                        "seventeenlive",
                        NetworkMode::ProxyRecommended,
                    )
                    .await?;
                let tok = seventeenlive::parse_auth_token(&String::from_utf8_lossy(&resp.body))?;
                resolved_url = seventeenlive::with_token(&resolved_url, &tok);
            }
        }
        "looklive" => {
            let c = http_client()?;
            if let Ok(parsed) = url::Url::parse(&resolved_url) {
                if parsed.scheme() == "wss" || parsed.scheme() == "ws" {
                    let scheme = if parsed.scheme() == "ws" {
                        "http"
                    } else {
                        "https"
                    };
                    let host = parsed.host_str().unwrap_or("");
                    let port_part = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
                    let hs_url = format!(
                        "{scheme}://{host}{port_part}/socket.io/1/?t={}",
                        wire::now_ms()
                    );
                    validate_outbound_url_with_policy(&hs_url, outbound_policy)?;
                    let resp = c
                        .send_request_full(
                            Method::GET,
                            &hs_url,
                            &req_headers,
                            None,
                            "looklive",
                            NetworkMode::Direct,
                        )
                        .await?;
                    let sid = looklive::parse_handshake_sid(&String::from_utf8_lossy(&resp.body))?;
                    resolved_url = format!(
                        "{}://{host}{port_part}/socket.io/1/websocket/{sid}",
                        parsed.scheme()
                    );
                }
            }
            look_guest = Some(looklive::LookGuest::random());
        }
        "kugoulive" => {
            if resolved_url.starts_with("https://") {
                let c = http_client()?;
                let d_url = kugoulive::dispatch_url(&endpoint.room_id, wire::now_ms());
                validate_outbound_url_with_policy(&d_url, outbound_policy)?;
                let resp = c
                    .send_request_full(
                        Method::GET,
                        &d_url,
                        &req_headers,
                        None,
                        "kugoulive",
                        NetworkMode::Direct,
                    )
                    .await?;
                let grant = kugoulive::parse_grant(&String::from_utf8_lossy(&resp.body))?;
                resolved_url = grant.endpoints[0].clone();
                kugou_token = grant.token;
            }
        }
        "acfun" => {
            let sec = acfun::decode_security_key(prism_meta(endpoint, "x-prism-acfun-security"))
                .ok_or_else(|| {
                    PrismError::InvalidArgument("acfun missing valid acSecurity".to_string())
                })?;
            let attach = prism_meta(endpoint, "x-prism-acfun-attach").to_string();
            acfun_tickets = prism_meta(endpoint, "x-prism-acfun-tickets")
                .split(',')
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect();
            if acfun_tickets.is_empty() {
                return Err(PrismError::InvalidArgument(
                    "acfun missing tickets".to_string(),
                ));
            }
            acfun_link = Some(acfun::AcfunLink::new(
                endpoint.uid,
                endpoint.buvid.clone(),
                endpoint.token.clone(),
                endpoint.room_id.clone(),
                attach,
                sec,
            ));
        }
        "yy" => {
            let top_sid = prism_meta(endpoint, "x-prism-yy-topsid")
                .parse::<u32>()
                .unwrap_or(0);
            let sub_sid = prism_meta(endpoint, "x-prism-yy-subsid")
                .parse::<u32>()
                .unwrap_or(0);
            let uuid = yy::make_uuid();
            resolved_url = yy::endpoint_url(&uuid);
            yy_session = Some(yy::YySession::new(top_sid, sub_sid, uuid));
        }
        _ => {}
    }

    validate_outbound_url_with_policy(&resolved_url, outbound_policy)?;

    let is_plain_ws = resolved_url.starts_with("ws://");
    let mut req = resolved_url.as_str().into_client_request().map_err(|e| {
        PrismError::Network(jdlive::redact_token(&format!("invalid ws request: {e}")))
    })?;
    for (k, v) in &endpoint.headers {
        if k.eq_ignore_ascii_case("x-twitch-login")
            || k.to_ascii_lowercase().starts_with("x-prism-")
        {
            continue;
        }
        // Never leak user cookies over unencrypted ws:// fallback (e.g. SOOP CHPT).
        if is_plain_ws && k.eq_ignore_ascii_case("cookie") {
            continue;
        }
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            req.headers_mut().insert(name, val);
        }
    }

    let site_mode = if is_overseas_site(platform) {
        NetworkMode::ProxyRecommended
    } else {
        NetworkMode::Direct
    };
    let proxy_url = proxy_config.resolve_proxy_for_site(platform, site_mode);
    let (ws_stream, _) = if let Some(ref p_url) = proxy_url {
        let target_parsed = url::Url::parse(&resolved_url).map_err(|e| {
            PrismError::Network(jdlive::redact_token(&format!("invalid ws url: {e}")))
        })?;
        let target_host = target_parsed
            .host_str()
            .ok_or_else(|| PrismError::Network("ws url missing host".to_string()))?
            .to_string();
        let target_port = target_parsed
            .port_or_known_default()
            .unwrap_or(if is_plain_ws { 80 } else { 443 });
        let tcp = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            res = dial_tcp_via_proxy(p_url, &target_host, target_port) => res?,
        };
        tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            res = client_async_tls_with_config(req, tcp, None, None) => {
                res.map_err(|e| PrismError::Network(jdlive::redact_token(&format!("proxied ws connect failed: {e}"))))?
            }
        }
    } else {
        tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            res = connect_async_with_config(req, None, false) => {
                res.map_err(|e| PrismError::Network(jdlive::redact_token(&format!("ws connect failed: {e}"))))?
            }
        }
    };
    let (mut sink, mut stream) = ws_stream.split();

    let hb_interval = match platform {
        "bilibili" => {
            let room_num = endpoint.room_id.parse::<u64>().unwrap_or(0);
            let auth = bilibili::encode_auth_packet_v3(
                room_num,
                endpoint.uid,
                &endpoint.token,
                &endpoint.buvid,
            );
            sink.send(Message::Binary(auth.into()))
                .await
                .map_err(|e| PrismError::Network(format!("bilibili auth send failed: {e}")))?;
            Some(Duration::from_secs(30))
        }
        "douyu" => {
            let login = douyu::encode_login_req(&endpoint.room_id);
            let join = douyu::encode_join_group(&endpoint.room_id);
            sink.send(Message::Binary(login.into()))
                .await
                .map_err(|e| PrismError::Network(format!("douyu login send failed: {e}")))?;
            sink.send(Message::Binary(join.into()))
                .await
                .map_err(|e| PrismError::Network(format!("douyu join send failed: {e}")))?;
            Some(Duration::from_secs(45))
        }
        "huya" => {
            let reg = huya::encode_register(endpoint.uid);
            let hb = huya::encode_heartbeat();
            sink.send(Message::Binary(reg.into()))
                .await
                .map_err(|e| PrismError::Network(format!("huya register send failed: {e}")))?;
            sink.send(Message::Binary(hb.into()))
                .await
                .map_err(|e| PrismError::Network(format!("huya heartbeat send failed: {e}")))?;
            Some(Duration::from_secs(60))
        }
        "douyin" => {
            let hb = douyin::encode_heartbeat();
            sink.send(Message::Binary(hb.into()))
                .await
                .map_err(|e| PrismError::Network(format!("douyin heartbeat send failed: {e}")))?;
            Some(Duration::from_secs(10))
        }
        "twitch" => {
            let nick = endpoint
                .headers
                .get("x-twitch-login")
                .map(String::as_str)
                .unwrap_or("");
            let login = if !nick.is_empty() && !endpoint.token.is_empty() {
                Some((nick, endpoint.token.as_str()))
            } else {
                None
            };
            for line in twitch::encode_join_lines(&endpoint.room_id, login) {
                sink.send(Message::Text(line.into()))
                    .await
                    .map_err(|e| PrismError::Network(format!("twitch join send failed: {e}")))?;
            }
            None
        }
        "fc2live" => Some(Duration::from_secs(30)),
        "picarto" => Some(Duration::from_secs(50)),
        "chzzk" => {
            let join = chzzk::encode_join(&endpoint.room_id, &endpoint.token);
            sink.send(Message::Text(join.into()))
                .await
                .map_err(|e| PrismError::Network(format!("chzzk join send failed: {e}")))?;
            Some(Duration::from_secs(20))
        }
        "pandalive" => {
            let connect = pandalive::encode_connect(&endpoint.token);
            let sub = pandalive::encode_subscribe(&endpoint.room_id);
            sink.send(Message::Text(connect.into()))
                .await
                .map_err(|e| PrismError::Network(format!("pandalive connect send failed: {e}")))?;
            sink.send(Message::Text(sub.into())).await.map_err(|e| {
                PrismError::Network(format!("pandalive subscribe send failed: {e}"))
            })?;
            Some(Duration::from_secs(25))
        }
        "soop" => {
            sink.send(Message::Text(soop::LOGIN_PACKET.into()))
                .await
                .map_err(|e| PrismError::Network(format!("soop login send failed: {e}")))?;
            tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                _ = tokio::time::sleep(Duration::from_millis(200)) => {}
            }
            let join = soop::encode_join(&endpoint.token);
            sink.send(Message::Text(join.into()))
                .await
                .map_err(|e| PrismError::Network(format!("soop join send failed: {e}")))?;
            Some(Duration::from_secs(20))
        }
        "missevan" => {
            let join = missevan::encode_join(
                &endpoint.room_id,
                "prism-v6-anon-0000-4000-8000-000000000001",
            );
            sink.send(Message::Text(join.into()))
                .await
                .map_err(|e| PrismError::Network(format!("missevan join send failed: {e}")))?;
            Some(Duration::from_secs(30))
        }
        "kick" => {
            let chat_ch = kick::chat_channel(&endpoint.room_id);
            sink.send(Message::Text(kick::subscribe_frame(&chat_ch).into()))
                .await
                .map_err(|e| PrismError::Network(format!("kick subscribe failed: {e}")))?;
            if !endpoint.buvid.is_empty() {
                let bc = kick::broadcast_channel(&endpoint.buvid);
                let kc = kick::kicks_channel(&endpoint.buvid);
                let _ = sink
                    .send(Message::Text(kick::subscribe_frame(&bc).into()))
                    .await;
                let _ = sink
                    .send(Message::Text(kick::subscribe_frame(&kc).into()))
                    .await;
            }
            Some(Duration::from_secs(30))
        }
        "showroom" => {
            let sub = showroom::subscribe_frame(&endpoint.token);
            sink.send(Message::Text(sub.into()))
                .await
                .map_err(|e| PrismError::Network(format!("showroom sub failed: {e}")))?;
            Some(Duration::from_secs(60))
        }
        "twitcasting" | "jdlive" | "seventeenlive" | "looklive" => Some(Duration::from_secs(60)),
        "kilakila" => {
            let join = kilakila::join_frame(&endpoint.room_id);
            sink.send(Message::Text(join.into()))
                .await
                .map_err(|e| PrismError::Network(format!("kilakila join failed: {e}")))?;
            Some(Duration::from_secs(25))
        }
        "sixroom" => {
            let login = sixroom::login_frame(sixroom::guest_id(), &sixroom_uid);
            sink.send(Message::Text(login.into()))
                .await
                .map_err(|e| PrismError::Network(format!("sixroom login failed: {e}")))?;
            Some(Duration::from_secs(16))
        }
        "bigo" => Some(Duration::from_secs(10)),
        "xiaohongshu" => {
            let reg = xiaohongshu::register_frame("reg-1");
            sink.send(Message::Text(reg.into()))
                .await
                .map_err(|e| PrismError::Network(format!("xhs register failed: {e}")))?;
            let join = xiaohongshu::join_frame("join-1", &endpoint.room_id);
            sink.send(Message::Text(join.into()))
                .await
                .map_err(|e| PrismError::Network(format!("xhs join failed: {e}")))?;
            Some(Duration::from_secs(25))
        }
        "cc" => {
            cc_visitor = wire::random_uuid_v4();
            let reg = cc::registration_packet(&cc_visitor)?;
            sink.send(Message::Binary(reg.into()))
                .await
                .map_err(|e| PrismError::Network(format!("cc register failed: {e}")))?;
            Some(Duration::from_secs(30))
        }
        "kugoulive" => {
            let login = kugoulive::login_frame(
                &endpoint.room_id,
                &kugou_token,
                &wire::random_uuid_v4(),
                &wire::random_uuid_v4(),
                "",
                false,
            );
            sink.send(Message::Binary(login.into()))
                .await
                .map_err(|e| PrismError::Network(format!("kugou login failed: {e}")))?;
            Some(Duration::from_secs(10))
        }
        "yy" => {
            if let Some(ref mut sess) = yy_session {
                let first = sess.begin_handshake();
                sink.send(Message::Binary(first.into()))
                    .await
                    .map_err(|e| PrismError::Network(format!("yy handshake failed: {e}")))?;
            }
            Some(Duration::from_secs(5))
        }
        "acfun" => {
            if let Some(ref mut link) = acfun_link {
                let reg = link.register()?;
                sink.send(Message::Binary(reg.into()))
                    .await
                    .map_err(|e| PrismError::Network(format!("acfun register failed: {e}")))?;
            }
            Some(Duration::from_secs(10))
        }
        other => {
            return Err(PrismError::InvalidArgument(format!(
                "unsupported live danmaku platform `{other}`"
            )));
        }
    };

    let mut heartbeat = hb_interval.map(tokio::time::interval);
    if let Some(ref mut iv) = heartbeat {
        iv.tick().await; // consume immediate first tick
    }
    let mut fc2_hb_id = 1u64;
    let mut panda_hb_id = pandalive::SUBSCRIBE_ID + 1;

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                let _ = sink.close().await;
                return Ok(());
            }
            _ = async {
                if let Some(ref mut iv) = heartbeat {
                    iv.tick().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                match platform {
                    "bilibili" | "douyu" | "huya" | "douyin" => {
                        let bytes = match platform {
                            "bilibili" => bilibili::encode_heartbeat_packet(),
                            "douyu" => douyu::encode_heartbeat(),
                            "huya" => huya::encode_heartbeat(),
                            _ => douyin::encode_heartbeat(),
                        };
                        if let Err(e) = sink.send(Message::Binary(bytes.into())).await {
                            return Err(PrismError::Network(format!("heartbeat send failed: {e}")));
                        }
                    }
                    "fc2live" => {
                        let frame = fc2live::encode_heartbeat(fc2_hb_id);
                        fc2_hb_id = fc2_hb_id.wrapping_add(1);
                        if let Err(e) = sink.send(Message::Text(frame.into())).await {
                            return Err(PrismError::Network(format!("fc2 heartbeat send failed: {e}")));
                        }
                    }
                    "picarto" => {
                        if let Err(e) = sink.send(Message::Text(picarto::HEARTBEAT_FRAME.into())).await {
                            return Err(PrismError::Network(format!("picarto heartbeat send failed: {e}")));
                        }
                    }
                    "chzzk" => {
                        if let Err(e) = sink.send(Message::Text(chzzk::PING_FRAME.into())).await {
                            return Err(PrismError::Network(format!("chzzk ping send failed: {e}")));
                        }
                    }
                    "pandalive" => {
                        let frame = pandalive::encode_ping(panda_hb_id);
                        panda_hb_id = panda_hb_id.wrapping_add(1);
                        if let Err(e) = sink.send(Message::Text(frame.into())).await {
                            return Err(PrismError::Network(format!("pandalive ping send failed: {e}")));
                        }
                    }
                    "soop" => {
                        if let Err(e) = sink.send(Message::Text(soop::HEARTBEAT_PACKET.into())).await {
                            return Err(PrismError::Network(format!("soop heartbeat send failed: {e}")));
                        }
                    }
                    "missevan" => {
                        if let Err(e) = sink.send(Message::Text(missevan::HEARTBEAT_FRAME.into())).await {
                            return Err(PrismError::Network(format!("missevan heartbeat send failed: {e}")));
                        }
                    }
                    "kick" => {
                        let _ = sink.send(Message::Text(kick::PING_FRAME.into())).await;
                    }
                    "showroom" => {
                        let _ = sink.send(Message::Text(showroom::PING_FRAME.into())).await;
                    }
                    "kilakila" => {
                        let _ = sink.send(Message::Text(kilakila::PING_FRAME.into())).await;
                    }
                    "sixroom" => {
                        let _ = sink.send(Message::Text(sixroom::HEARTBEAT_FRAME.into())).await;
                    }
                    "bigo" => {
                        if bigo_login_sent {
                            let _ = sink.send(Message::Text(bigo::ping_frame().into())).await;
                        }
                    }
                    "xiaohongshu" => {
                        let _ = sink.send(Message::Text(xiaohongshu::HEARTBEAT_FRAME.into())).await;
                    }
                    "looklive" => {
                        let _ = sink.send(Message::Text(looklive::LINK_HEARTBEAT.into())).await;
                    }
                    "cc" => {
                        if let Ok(pkt) = cc::heartbeat_packet() {
                            let _ = sink.send(Message::Binary(pkt.into())).await;
                        }
                    }
                    "kugoulive" => {
                        let _ = sink
                            .send(Message::Binary(kugoulive::HEARTBEAT_BYTES.to_vec().into()))
                            .await;
                    }
                    "yy" => {
                        if let Some(ref sess) = yy_session {
                            if let Some(hb) = sess.heartbeat() {
                                let _ = sink.send(Message::Binary(hb.into())).await;
                            }
                        }
                    }
                    "acfun" => {
                        if let Some(ref mut link) = acfun_link {
                            if link.registered() {
                                acfun_hb_count = acfun_hb_count.wrapping_add(1);
                                if acfun_hb_count.is_multiple_of(5) {
                                    if let Ok(ka) = link.keep_alive() {
                                        let _ = sink.send(Message::Binary(ka.into())).await;
                                    }
                                }
                                if let Some(t) = acfun_tickets.first() {
                                    if let Ok(hb) = link.heartbeat(t) {
                                        let _ = sink.send(Message::Binary(hb.into())).await;
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            msg_opt = stream.next() => {
                let Some(msg_res) = msg_opt else {
                    return Ok(());
                };
                let msg = msg_res.map_err(|e| PrismError::Network(format!("ws read error: {e}")))?;
                match msg {
                    Message::Binary(bytes) => {
                        if platform == "douyin" {
                            match douyin::decode_frame(bytes.as_ref()) {
                                Ok((ack_opt, events)) => {
                                    if let Some(ack) = ack_opt {
                                        let _ = sink.send(Message::Binary(ack.into())).await;
                                    }
                                    let mut pipe = pipeline.lock();
                                    for ev in events {
                                        pipe.push_event(ev);
                                    }
                                }
                                Err(err) => {
                                    let msg = format!("douyin decode error: {err}");
                                    warn!("Danmaku {msg}");
                                    *last_error.lock() = Some(msg);
                                }
                            }
                        } else if platform == "missevan" {
                            match missevan::decode_binary_frame(bytes.as_ref()) {
                                Ok(evs) => {
                                    let mut pipe = pipeline.lock();
                                    for ev in evs {
                                        pipe.push_event(ev);
                                    }
                                }
                                Err(err) => {
                                    let msg = format!("missevan decode error: {err}");
                                    warn!("Danmaku {msg}");
                                    *last_error.lock() = Some(msg);
                                }
                            }
                        } else if platform == "jdlive" {
                            let f = jdlive::decode_binary(
                                bytes.as_ref(),
                                &endpoint.room_id,
                                jd_mask_key.as_deref(),
                            );
                            let mut pipe = pipeline.lock();
                            for ev in f.events {
                                pipe.push_event(ev);
                            }
                            if f.ended {
                                return Ok(());
                            }
                        } else if platform == "cc" {
                            if let Ok(pkt) = cc::decode_packet(bytes.as_ref()) {
                                if pkt.sid == 6144 && pkt.cid == 2 {
                                    if pkt.body.get_str("result").and_then(wire::MsgPack::as_i64) == Some(0) {
                                        let rid = endpoint.room_id.parse::<i64>().unwrap_or(0);
                                        let cid = prism_meta(endpoint, "x-prism-cc-cid").parse::<i64>().unwrap_or(0);
                                        let gtype = prism_meta(endpoint, "x-prism-cc-gametype").parse::<i64>().unwrap_or(0);
                                        if let Ok(p513) = cc::subscribe_513_packet() {
                                            let _ = sink.send(Message::Binary(p513.into())).await;
                                        }
                                        if let Ok(jp) = cc::join_packet(rid, cid, gtype, &cc_visitor) {
                                            let _ = sink.send(Message::Binary(jp.into())).await;
                                        }
                                    } else {
                                        return Err(PrismError::Network("cc registration refused".to_string()));
                                    }
                                } else {
                                    let anchor = prism_meta(endpoint, "x-prism-cc-anchor").parse::<i64>().unwrap_or(0);
                                    let evs = cc::decode_messages(&pkt, anchor);
                                    let mut pipe = pipeline.lock();
                                    for ev in evs {
                                        pipe.push_event(ev);
                                    }
                                }
                            }
                        } else if platform == "kugoulive" {
                            let f = kugoulive::decode_frame(bytes.as_ref(), &endpoint.room_id);
                            if let Some((eno, msg)) = f.refusal {
                                return Err(PrismError::Network(format!("kugou login refused: {eno} {msg}")));
                            }
                            if let Some(ack) = f.ack {
                                let _ = sink.send(Message::Binary(ack.into())).await;
                            }
                            let mut pipe = pipeline.lock();
                            for ev in f.events {
                                pipe.push_event(ev);
                            }
                        } else if platform == "yy" {
                            if let Some(ref mut sess) = yy_session {
                                let batch = sess.consume(bytes.as_ref());
                                for out_pkt in batch.outbound {
                                    let _ = sink.send(Message::Binary(out_pkt.into())).await;
                                }
                                let mut pipe = pipeline.lock();
                                for ev in batch.events {
                                    pipe.push_event(ev);
                                }
                                if let Some(fail) = batch.failure {
                                    return Err(PrismError::Network(fail));
                                }
                            }
                        } else if platform == "acfun" {
                            if let Some(ref mut link) = acfun_link {
                                if let Ok(pkt) = link.read(bytes.as_ref()) {
                                    match pkt.command.as_str() {
                                        acfun::REGISTER_CMD => {
                                            if pkt.error_code != 0 || !link.registered() {
                                                return Err(PrismError::Network(format!(
                                                    "acfun register refused ({})",
                                                    pkt.error_code
                                                )));
                                            }
                                            if let Ok(ka) = link.keep_alive() {
                                                let _ = sink.send(Message::Binary(ka.into())).await;
                                            }
                                            if let Some(t) = acfun_tickets.first() {
                                                if let Ok(er) = link.enter_room(t, 0) {
                                                    let _ = sink.send(Message::Binary(er.into())).await;
                                                }
                                            }
                                        }
                                        acfun::MESSAGE_CMD => {
                                            if let Ok(ack) = link.push_ack(&pkt.command, pkt.seq_id) {
                                                let _ = sink.send(Message::Binary(ack.into())).await;
                                            }
                                            let push = acfun::decode_push(&pkt.payload);
                                            let mut pipe = pipeline.lock();
                                            for ev in push.events {
                                                pipe.push_event(ev);
                                            }
                                            if push.ticket_invalid {
                                                return Err(PrismError::Network(
                                                    "acfun ticket invalidated".to_string(),
                                                ));
                                            }
                                        }
                                        cmd if cmd.starts_with(acfun::PUSH_PREFIX) => {
                                            if let Ok(ack) = link.push_ack(cmd, pkt.seq_id) {
                                                let _ = sink.send(Message::Binary(ack.into())).await;
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        } else if let Err(err) =
                            pipeline.lock().ingest_raw_packet(platform, bytes.as_ref())
                        {
                            let msg = format!("packet decode error: {err}");
                            warn!("Danmaku `{platform}` {msg}");
                            *last_error.lock() = Some(msg);
                        }
                    }
                    Message::Text(text) => {
                        match platform {
                            "twitch" => {
                                for parsed in twitch::parse_irc_lines(text.as_str()) {
                                    match parsed {
                                        twitch::TwitchIrcMessage::Ping(arg) => {
                                            let pong = format!("PONG {arg}");
                                            let _ = sink.send(Message::Text(pong.into())).await;
                                        }
                                        twitch::TwitchIrcMessage::Event(ev) => {
                                            pipeline.lock().push_event(ev);
                                        }
                                    }
                                }
                            }
                            "fc2live" => match fc2live::decode_frame(text.as_str()) {
                                fc2live::Fc2FrameAction::Events(evs) => {
                                    let mut pipe = pipeline.lock();
                                    for ev in evs {
                                        pipe.push_event(ev);
                                    }
                                }
                                fc2live::Fc2FrameAction::Reconnect(reason) => {
                                    return Err(PrismError::Network(format!(
                                        "fc2 control reconnect requested: {reason}"
                                    )));
                                }
                                _ => {}
                            },
                            "picarto" => match picarto::decode_frame(text.as_str(), &endpoint.room_id) {
                                picarto::PicartoFrameAction::Events(evs) => {
                                    let mut pipe = pipeline.lock();
                                    for ev in evs {
                                        pipe.push_event(ev);
                                    }
                                }
                                picarto::PicartoFrameAction::TokenRefused => {
                                    return Err(PrismError::Network(
                                        "picarto chat token refused (JWT_TOKEN)".to_string(),
                                    ));
                                }
                            },
                            "chzzk" => match chzzk::decode_frame(text.as_str()) {
                                chzzk::ChzzkFrameAction::Ping => {
                                    let _ = sink.send(Message::Text(chzzk::PONG_FRAME.into())).await;
                                }
                                chzzk::ChzzkFrameAction::Joined { session_id } => {
                                    let recent = chzzk::encode_recent(&endpoint.room_id, &session_id);
                                    let _ = sink.send(Message::Text(recent.into())).await;
                                }
                                chzzk::ChzzkFrameAction::Events(evs) => {
                                    let mut pipe = pipeline.lock();
                                    for ev in evs {
                                        pipe.push_event(ev);
                                    }
                                }
                                chzzk::ChzzkFrameAction::Refused { code, message, .. } => {
                                    return Err(PrismError::Network(format!(
                                        "chzzk join refused: {code} {message}"
                                    )));
                                }
                                chzzk::ChzzkFrameAction::Closed => {
                                    return Err(PrismError::Network(
                                        "chzzk server ended session (90102)".to_string(),
                                    ));
                                }
                                chzzk::ChzzkFrameAction::None => {}
                            },
                            "pandalive" => {
                                let decoded = pandalive::decode_frame(text.as_str(), &endpoint.room_id);
                                if let Some(refusal) = decoded.refusal {
                                    return Err(PrismError::Network(format!(
                                        "pandalive chat refused: {refusal}"
                                    )));
                                }
                                let mut pipe = pipeline.lock();
                                for ev in decoded.events {
                                    pipe.push_event(ev);
                                }
                            }
                            "missevan" => {
                                let evs = missevan::decode_json_text(text.as_str());
                                let mut pipe = pipeline.lock();
                                for ev in evs {
                                    pipe.push_event(ev);
                                }
                            }
                            "kick" => match kick::decode_frame(text.as_str(), &endpoint.room_id) {
                                kick::KickFrameAction::Ping => {
                                    let _ = sink.send(Message::Text(kick::PONG_FRAME.into())).await;
                                }
                                kick::KickFrameAction::Error(err) => {
                                    return Err(PrismError::Network(format!("kick pusher error: {err}")));
                                }
                                kick::KickFrameAction::Events(evs) => {
                                    let mut pipe = pipeline.lock();
                                    for ev in evs {
                                        pipe.push_event(ev);
                                    }
                                }
                                _ => {}
                            },
                            "showroom" => {
                                let evs = showroom::decode_frame(text.as_str(), &endpoint.token);
                                let mut pipe = pipeline.lock();
                                for ev in evs {
                                    pipe.push_event(ev);
                                }
                            }
                            "twitcasting" => {
                                let evs = twitcasting::decode_frame(text.as_str());
                                let mut pipe = pipeline.lock();
                                for ev in evs {
                                    pipe.push_event(ev);
                                }
                            }
                            "jdlive" => {
                                let f = jdlive::decode_text(text.as_str(), &endpoint.room_id);
                                let mut pipe = pipeline.lock();
                                for ev in f.events {
                                    pipe.push_event(ev);
                                }
                                if f.ended {
                                    return Ok(());
                                }
                            }
                            "kilakila" => match kilakila::decode_frame(text.as_str(), &endpoint.room_id) {
                                kilakila::KilakilaFrameAction::Events(evs) => {
                                    let mut pipe = pipeline.lock();
                                    for ev in evs {
                                        pipe.push_event(ev);
                                    }
                                }
                                kilakila::KilakilaFrameAction::Refused(msg) => {
                                    return Err(PrismError::Network(format!("kilakila join refused: {msg}")));
                                }
                                kilakila::KilakilaFrameAction::Dropped => {
                                    return Err(PrismError::Network("kilakila server dropped".to_string()));
                                }
                                _ => {}
                            },
                            "sixroom" => {
                                let f = sixroom::decode_frame(text.as_str());
                                if let Some(refusal) = f.refusal {
                                    return Err(PrismError::Network(format!("sixroom refused: {refusal}")));
                                }
                                if f.login_failed {
                                    return Err(PrismError::Network("sixroom login failed".to_string()));
                                }
                                if f.joined {
                                    let _ = sink.send(Message::Text(sixroom::HEARTBEAT_FRAME.into())).await;
                                }
                                let mut pipe = pipeline.lock();
                                for ev in f.events {
                                    pipe.push_event(ev);
                                }
                            }
                            "bigo" => {
                                let f = bigo::decode_frame(text.as_str(), &endpoint.room_id);
                                if let Some(refusal) = f.refusal {
                                    return Err(PrismError::Network(format!("bigo refused: {refusal}")));
                                }
                                if let Some(ch) = f.challenge {
                                    if !bigo_answered {
                                        bigo_answered = true;
                                        let ans = bigo::current_answer_frame(&ch);
                                        let _ = sink.send(Message::Text(ans.into())).await;
                                        tokio::select! {
                                            _ = cancel.cancelled() => return Ok(()),
                                            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                                        }
                                        if let Some(ref v) = bigo_visitor {
                                            bigo_login_sent = true;
                                            let login = bigo::login_frame(v);
                                            let _ = sink.send(Message::Text(login.into())).await;
                                        }
                                    }
                                }
                                if f.logged_in {
                                    if let Some(ref v) = bigo_visitor {
                                        let enter = bigo::enter_frame(&endpoint.room_id, v);
                                        let _ = sink.send(Message::Text(enter.into())).await;
                                    }
                                }
                                if f.idle {
                                    return Ok(());
                                }
                                if f.entered {
                                    let owner = endpoint.uid.to_string();
                                    let users = bigo::users_frame(&owner, &endpoint.room_id);
                                    let _ = sink.send(Message::Text(users.into())).await;
                                }
                                let mut pipe = pipeline.lock();
                                for ev in f.events {
                                    pipe.push_event(ev);
                                }
                            }
                            "seventeenlive" => {
                                let f = seventeenlive::decode_frame(text.as_str(), &endpoint.room_id);
                                match f.signal {
                                    seventeenlive::SeventeenLiveSignal::Connected => {
                                        let att = seventeenlive::attach_frame(&endpoint.room_id);
                                        let _ = sink.send(Message::Text(att.into())).await;
                                    }
                                    seventeenlive::SeventeenLiveSignal::Detached => {
                                        let att = seventeenlive::attach_frame(&endpoint.room_id);
                                        let _ = sink.send(Message::Text(att.into())).await;
                                    }
                                    seventeenlive::SeventeenLiveSignal::Disconnected
                                    | seventeenlive::SeventeenLiveSignal::Error => {
                                        return Err(PrismError::Network(format!(
                                            "17live ably error: {}",
                                            f.error.unwrap_or_default()
                                        )));
                                    }
                                    _ => {}
                                }
                                let mut pipe = pipeline.lock();
                                for ev in f.events {
                                    pipe.push_event(ev);
                                }
                                if f.ended {
                                    return Ok(());
                                }
                            }
                            "looklive" => {
                                let f = looklive::decode_frame(text.as_str());
                                for reply in f.replies {
                                    let _ = sink.send(Message::Text(reply.into())).await;
                                }
                                if f.opened {
                                    let cid = prism_meta(endpoint, "x-prism-chatroom-id");
                                    if let Some(ref g) = look_guest {
                                        let login = looklive::login_frame(cid, g, look_serial, false);
                                        look_serial = look_serial.wrapping_add(1);
                                        let _ = sink.send(Message::Text(login.into())).await;
                                    }
                                }
                                if let Some(code) = f.refusal {
                                    return Err(PrismError::Network(format!("looklive login refused: {code}")));
                                }
                                if f.kicked.is_some() || f.dropped {
                                    return Err(PrismError::Network("looklive disconnected".to_string()));
                                }
                                let mut pipe = pipeline.lock();
                                for ev in f.events {
                                    pipe.push_event(ev);
                                }
                            }
                            "xiaohongshu" => {
                                let evs = xiaohongshu::decode_frame(text.as_str(), &endpoint.room_id);
                                let mut pipe = pipeline.lock();
                                for ev in evs {
                                    pipe.push_event(ev);
                                }
                            }
                            _ => {}
                        }
                    }
                    Message::Ping(payload) => {
                        let _ = sink.send(Message::Pong(payload)).await;
                    }
                    Message::Close(_) => return Ok(()),
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core_types::DanmakuKind;
    use std::collections::BTreeMap;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    #[tokio::test]
    async fn strict_ssrf_rejects_loopback_ws_endpoint_before_spawning() {
        let ep = DanmakuEndpoint {
            platform_id: "bilibili".to_string(),
            room_id: "21452505".to_string(),
            urls: vec!["ws://127.0.0.1:9999/sub".to_string()],
            token: "t".to_string(),
            uid: 0,
            buvid: String::new(),
            headers: BTreeMap::new(),
        };
        let err = LiveDanmakuHandle::spawn(
            ep,
            OutboundPolicy::StrictSsrf,
            CancellationToken::new(),
            64,
            16,
            64,
            &Handle::current(),
        )
        .err();
        assert!(matches!(err, Some(PrismError::SecurityPolicy(_))));
    }

    async fn wait_for_events(handle: &LiveDanmakuHandle, expected: usize) -> Vec<DanmakuEvent> {
        let mut out = Vec::new();
        for _ in 0..50 {
            out.extend(handle.drain_frame_batch(32));
            if out.len() >= expected {
                return out;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        out
    }

    #[tokio::test]
    async fn live_ws_roundtrip_bilibili_douyu_and_twitch() {
        // 1. Bilibili mock WS server
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let srv = tokio::spawn(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                let mut ws = accept_async(tcp).await.unwrap();
                let _auth = ws.next().await.unwrap().unwrap();
                let ack = bilibili::encode_packet(
                    bilibili::PROTO_PLAIN_JSON,
                    bilibili::OP_AUTH_REPLY,
                    1,
                    br#"{"code":0}"#,
                );
                ws.send(Message::Binary(ack.into())).await.unwrap();
                let sc = bilibili::encode_packet(
                    bilibili::PROTO_PLAIN_JSON,
                    bilibili::OP_MESSAGE,
                    0,
                    r#"{"cmd":"SUPER_CHAT_MESSAGE","data":{"id":7,"start_time":1700,"message":"WS醒目留言","user_info":{"uname":"VIP"}}}"#.as_bytes(),
                );
                ws.send(Message::Binary(sc.into())).await.unwrap();
                tokio::time::sleep(Duration::from_millis(120)).await;
            });

            let parent = CancellationToken::new();
            let handle = LiveDanmakuHandle::spawn(
                DanmakuEndpoint {
                    platform_id: "bilibili".to_string(),
                    room_id: "21452505".to_string(),
                    urls: vec![format!("ws://127.0.0.1:{port}/sub")],
                    token: "tok".to_string(),
                    uid: 0,
                    buvid: "buv".to_string(),
                    headers: BTreeMap::new(),
                },
                OutboundPolicy::AllowLoopback,
                parent.clone(),
                64,
                16,
                64,
                &Handle::current(),
            )
            .unwrap();
            let events = wait_for_events(&handle, 1).await;
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].kind, DanmakuKind::SuperChat);
            assert_eq!(events[0].text, "WS醒目留言");
            parent.cancel();
            srv.await.unwrap();
        }

        // 2. Douyu mock WS server
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let srv = tokio::spawn(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                let mut ws = accept_async(tcp).await.unwrap();
                let _login = ws.next().await.unwrap().unwrap();
                let _join = ws.next().await.unwrap().unwrap();
                let mut frame =
                    douyu::encode_stt_packet("type@=chatmsg/nn@=水友甲/txt@=斗鱼WS通了/col@=0/");
                frame[8..10].copy_from_slice(&douyu::MSG_TYPE_SERVER_TO_CLIENT.to_le_bytes());
                ws.send(Message::Binary(frame.into())).await.unwrap();
                tokio::time::sleep(Duration::from_millis(120)).await;
            });
            let handle = LiveDanmakuHandle::spawn(
                DanmakuEndpoint {
                    platform_id: "douyu".to_string(),
                    room_id: "9999".to_string(),
                    urls: vec![format!("ws://127.0.0.1:{port}")],
                    token: String::new(),
                    uid: 0,
                    buvid: String::new(),
                    headers: BTreeMap::new(),
                },
                OutboundPolicy::AllowLoopback,
                CancellationToken::new(),
                64,
                16,
                64,
                &Handle::current(),
            )
            .unwrap();
            let events = wait_for_events(&handle, 1).await;
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].text, "斗鱼WS通了");
            handle.stop();
            srv.await.unwrap();
        }

        // 3. Twitch IRC mock WS server
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let srv = tokio::spawn(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                let mut ws = accept_async(tcp).await.unwrap();
                for _ in 0..4 {
                    let _ = ws.next().await;
                }
                ws.send(Message::Text("PING :tmi.twitch.tv".into()))
                    .await
                    .unwrap();
                let pong = ws.next().await.unwrap().unwrap();
                assert_eq!(pong.to_text().unwrap(), "PONG :tmi.twitch.tv");
                ws.send(Message::Text(
                    "@display-name=DJFan :djfan!d@d.tmi.twitch.tv PRIVMSG #tokyodj :Hello live WS!\r\n"
                        .into(),
                ))
                .await
                .unwrap();
                tokio::time::sleep(Duration::from_millis(120)).await;
            });
            let handle = LiveDanmakuHandle::spawn(
                DanmakuEndpoint {
                    platform_id: "twitch".to_string(),
                    room_id: "tokyodj".to_string(),
                    urls: vec![format!("ws://127.0.0.1:{port}")],
                    token: String::new(),
                    uid: 0,
                    buvid: String::new(),
                    headers: BTreeMap::new(),
                },
                OutboundPolicy::AllowLoopback,
                CancellationToken::new(),
                64,
                16,
                64,
                &Handle::current(),
            )
            .unwrap();
            let events = wait_for_events(&handle, 1).await;
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].text, "Hello live WS!");
            handle.stop();
            srv.await.unwrap();
        }
    }

    #[tokio::test]
    async fn danmaku_ws_connects_via_http_connect_and_socks5_proxies() {
        use prism_net::tls_client::ProxyRoutingMode;

        // Shared mock Twitch WS server
        let spawn_ws = || async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let task = tokio::spawn(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                let mut ws = accept_async(tcp).await.unwrap();
                for _ in 0..4 {
                    let _ = ws.next().await;
                }
                ws.send(Message::Text(
                    "@display-name=ProxyUser :p!p@p.tmi.twitch.tv PRIVMSG #room :Proxied hello!\r\n"
                        .into(),
                ))
                .await
                .unwrap();
                tokio::time::sleep(Duration::from_millis(120)).await;
            });
            (port, task)
        };

        // 1. Mock HTTP CONNECT proxy
        {
            let (ws_port, ws_task) = spawn_ws().await;
            let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let proxy_port = proxy_listener.local_addr().unwrap().port();
            let proxy_task = tokio::spawn(async move {
                let (mut client, _) = proxy_listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let mut b = [0u8; 1];
                while buf.len() < 4096 {
                    if client.read(&mut b).await.unwrap() == 0 {
                        break;
                    }
                    buf.push(b[0]);
                    if buf.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&buf);
                assert!(req.starts_with(&format!("CONNECT 127.0.0.1:{ws_port} HTTP/1.1")));
                let mut upstream = TcpStream::connect(("127.0.0.1", ws_port)).await.unwrap();
                client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await
                    .unwrap();
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });

            let handle = LiveDanmakuHandle::spawn_with_proxy(
                DanmakuEndpoint {
                    platform_id: "twitch".to_string(),
                    room_id: "room".to_string(),
                    urls: vec![format!("ws://127.0.0.1:{ws_port}")],
                    token: String::new(),
                    uid: 0,
                    buvid: String::new(),
                    headers: BTreeMap::new(),
                },
                ProxyConfig {
                    default_proxy: Some(format!("http://127.0.0.1:{proxy_port}")),
                    routing_mode: ProxyRoutingMode::SmartSplit,
                    outbound_policy: OutboundPolicy::AllowLoopback,
                    ..ProxyConfig::default()
                },
                CancellationToken::new(),
                32,
                8,
                32,
                &Handle::current(),
            )
            .unwrap();
            let evs = wait_for_events(&handle, 1).await;
            assert_eq!(evs.len(), 1);
            assert_eq!(evs[0].text, "Proxied hello!");
            handle.stop();
            let _ = ws_task.await;
            let _ = proxy_task.await;
        }

        // 2. Mock SOCKS5 proxy (no-auth, ATYP=domain)
        {
            let (ws_port, ws_task) = spawn_ws().await;
            let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let proxy_port = proxy_listener.local_addr().unwrap().port();
            let proxy_task = tokio::spawn(async move {
                let (mut client, _) = proxy_listener.accept().await.unwrap();
                let mut g = [0u8; 3];
                client.read_exact(&mut g).await.unwrap();
                assert_eq!(g[0], 0x05);
                client.write_all(&[0x05, 0x00]).await.unwrap();
                let mut hdr = [0u8; 5];
                client.read_exact(&mut hdr).await.unwrap();
                assert_eq!(hdr[3], 0x03);
                let mut domain = vec![0u8; usize::from(hdr[4])];
                client.read_exact(&mut domain).await.unwrap();
                let mut port_b = [0u8; 2];
                client.read_exact(&mut port_b).await.unwrap();
                let port = u16::from_be_bytes(port_b);
                assert_eq!(String::from_utf8_lossy(&domain), "127.0.0.1");
                assert_eq!(port, ws_port);
                let mut upstream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                client
                    .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                    .await
                    .unwrap();
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });

            let handle = LiveDanmakuHandle::spawn_with_proxy(
                DanmakuEndpoint {
                    platform_id: "twitch".to_string(),
                    room_id: "room".to_string(),
                    urls: vec![format!("ws://127.0.0.1:{ws_port}")],
                    token: String::new(),
                    uid: 0,
                    buvid: String::new(),
                    headers: BTreeMap::new(),
                },
                ProxyConfig {
                    default_proxy: Some(format!("socks5h://127.0.0.1:{proxy_port}")),
                    routing_mode: ProxyRoutingMode::SmartSplit,
                    outbound_policy: OutboundPolicy::AllowLoopback,
                    ..ProxyConfig::default()
                },
                CancellationToken::new(),
                32,
                8,
                32,
                &Handle::current(),
            )
            .unwrap();
            let evs = wait_for_events(&handle, 1).await;
            assert_eq!(evs.len(), 1);
            assert_eq!(evs[0].text, "Proxied hello!");
            handle.stop();
            let _ = ws_task.await;
            let _ = proxy_task.await;
        }
    }
}
