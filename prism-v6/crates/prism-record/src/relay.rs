use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use futures_util::StreamExt;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use crate::remuxer::FlvParser;
use crate::stream_tee::{RecordConfig, StreamTee};
use prism_net::tls_client::{NetworkMode, ProxyConfig, StealthTlsClient};

/// Upstream Live Stream Configuration passed from Dart or Rust callers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamSessionConfig {
    pub session_id: String,
    pub upstream_url: String,
    pub site: String,
    pub network_mode: NetworkMode,
    pub headers: HashMap<String, String>,
    pub is_flv: bool,
    /// Optional per-session bearer token required via `Authorization: Bearer <token>`
    /// header or `?token=<token>` query parameter on loopback requests.
    #[serde(default)]
    pub auth_token: Option<String>,
}

/// An active registered stream session
struct ActiveSession {
    config: StreamSessionConfig,
    tee: Arc<StreamTee>,
    record_cancel: Option<CancellationToken>,
}

/// Constant-time byte slice comparison to prevent timing side-channels on bearer tokens.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Extracts a bearer token from either the `Authorization: Bearer <token>` header
/// or the `?token=<token>` query parameter (UTF-8 boundary safe).
fn extract_request_token<'a>(raw_path: &'a str, header_lines: &[&'a str]) -> Option<&'a str> {
    for line in header_lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("authorization") {
                let val = value.trim();
                if let Some((scheme, rest)) = val.split_once(char::is_whitespace) {
                    if scheme.eq_ignore_ascii_case("bearer") {
                        let tok = rest.trim();
                        if !tok.is_empty() {
                            return Some(tok);
                        }
                    }
                }
            }
        }
    }

    let query = raw_path
        .split_once('?')
        .map(|(_, q)| q.split('#').next().unwrap_or(q))?;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "token" && !v.is_empty() {
                return Some(v);
            }
        }
    }

    None
}

/// Native Loopback Relay Engine
pub struct LoopbackRelayEngine {
    port: u16,
    client: StealthTlsClient,
    sessions: Arc<RwLock<HashMap<String, ActiveSession>>>,
    shutdown_token: CancellationToken,
    rt_handle: tokio::runtime::Handle,
}

impl LoopbackRelayEngine {
    pub async fn start(
        proxy_config: ProxyConfig,
        rt_handle: tokio::runtime::Handle,
    ) -> Result<Arc<Self>, std::io::Error> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let local_addr = listener.local_addr()?;
        let port = local_addr.port();

        info!("LoopbackRelayEngine listening on http://127.0.0.1:{}", port);

        let client = StealthTlsClient::new(proxy_config)
            .map_err(|e| std::io::Error::other(e.to_string()))?;

        let sessions = Arc::new(RwLock::new(HashMap::new()));
        let shutdown_token = CancellationToken::new();

        let engine = Arc::new(Self {
            port,
            client,
            sessions: sessions.clone(),
            shutdown_token: shutdown_token.clone(),
            rt_handle: rt_handle.clone(),
        });

        // Spawn listener loop
        let engine_clone = engine.clone();
        rt_handle.spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown_token.cancelled() => {
                        info!("LoopbackRelayEngine server stopped");
                        break;
                    }
                    accept_res = listener.accept() => {
                        match accept_res {
                            Ok((stream, peer)) => {
                                let engine_ref = engine_clone.clone();
                                engine_clone.rt_handle.spawn(async move {
                                    if let Err(e) = engine_ref.handle_client(stream, peer).await {
                                        warn!("Relay client error from {}: {}", peer, e);
                                    }
                                });
                            }
                            Err(e) => {
                                error!("Relay accept error: {}", e);
                            }
                        }
                    }
                }
            }
        });

        Ok(engine)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn register_session(&self, config: StreamSessionConfig) -> String {
        let path = format!("/stream/{}", config.session_id);
        let session_id = config.session_id.clone();
        let token_suffix = config
            .auth_token
            .as_deref()
            .filter(|t| !t.is_empty())
            .map(|t| format!("?token={t}"))
            .unwrap_or_default();
        let tee = Arc::new(StreamTee::new(256));

        let active = ActiveSession {
            config,
            tee,
            record_cancel: None,
        };

        self.sessions.write().insert(session_id, active);
        format!("http://127.0.0.1:{}{}{}", self.port, path, token_suffix)
    }

    pub fn unregister_session(&self, session_id: &str) {
        let mut map = self.sessions.write();
        if let Some(mut session) = map.remove(session_id) {
            if let Some(cancel) = session.record_cancel.take() {
                cancel.cancel();
            }
        }
    }

    pub fn start_record(
        &self,
        session_id: &str,
        output_dir: PathBuf,
        file_prefix: String,
        max_slice_duration_secs: u64,
        max_slice_bytes: u64,
    ) -> bool {
        let mut map = self.sessions.write();
        if let Some(session) = map.get_mut(session_id) {
            if session.record_cancel.is_some() {
                return false; // Already recording
            }
            let cancel = CancellationToken::new();
            session.record_cancel = Some(cancel.clone());

            let config = RecordConfig {
                output_dir,
                file_prefix,
                max_slice_duration_secs,
                max_slice_bytes,
            };

            session.tee.start_recording(config, cancel, &self.rt_handle);
            true
        } else {
            false
        }
    }

    pub fn stop_record(&self, session_id: &str) -> bool {
        let mut map = self.sessions.write();
        if let Some(session) = map.get_mut(session_id) {
            if let Some(cancel) = session.record_cancel.take() {
                cancel.cancel();
                return true;
            }
        }
        false
    }

    pub fn is_recording(&self, session_id: &str) -> bool {
        let map = self.sessions.read();
        map.get(session_id)
            .map(|s| s.tee.is_recording())
            .unwrap_or(false)
    }

    pub fn shutdown(&self) {
        self.shutdown_token.cancel();
        let mut map = self.sessions.write();
        for (_, mut session) in map.drain() {
            if let Some(cancel) = session.record_cancel.take() {
                cancel.cancel();
            }
        }
    }

    async fn handle_client(
        &self,
        mut stream: TcpStream,
        _peer: SocketAddr,
    ) -> Result<(), std::io::Error> {
        let mut req_buf = Vec::with_capacity(2048);
        let mut tmp = [0u8; 2048];
        const MAX_HEADER_BYTES: usize = 16 * 1024;
        let mut headers_complete = false;
        loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Ok(());
            }
            req_buf.extend_from_slice(&tmp[..n]);
            if req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                headers_complete = true;
                break;
            }
            if req_buf.len() >= MAX_HEADER_BYTES {
                break;
            }
        }

        if !headers_complete {
            let too_large = "HTTP/1.1 431 Request Header Fields Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            stream.write_all(too_large.as_bytes()).await?;
            let _ = stream.flush().await;
            let _ = stream.shutdown().await;
            let mut discard = [0u8; 4096];
            for _ in 0..8 {
                match stream.try_read(&mut discard) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => continue,
                }
            }
            return Ok(());
        }

        let request_str = String::from_utf8_lossy(&req_buf);
        let mut lines = request_str.lines();
        let request_line = match lines.next() {
            Some(l) => l,
            None => return Ok(()),
        };
        let header_lines: Vec<&str> = lines.take_while(|l| !l.is_empty()).collect();

        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let raw_path = parts.next().unwrap_or("/");
        if !method.eq_ignore_ascii_case("GET") && !method.eq_ignore_ascii_case("HEAD") {
            let not_allowed = "HTTP/1.1 405 Method Not Allowed\r\nAllow: GET, HEAD\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            stream.write_all(not_allowed.as_bytes()).await?;
            return Ok(());
        }
        let path = raw_path.split(['?', '#']).next().unwrap_or(raw_path);
        let is_head = method.eq_ignore_ascii_case("HEAD");

        // Match /stream/<session_id>
        if let Some(session_id) = path.strip_prefix("/stream/") {
            let session_info = {
                let map = self.sessions.read();
                map.get(session_id)
                    .map(|s| (s.config.clone(), s.tee.clone()))
            };

            if let Some((config, tee)) = session_info {
                if let Some(expected_token) = config.auth_token.as_deref().filter(|t| !t.is_empty())
                {
                    let provided = extract_request_token(raw_path, &header_lines);
                    let authorized = provided
                        .map(|tok| constant_time_eq(tok.as_bytes(), expected_token.as_bytes()))
                        .unwrap_or(false);
                    if !authorized {
                        let unauth = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        stream.write_all(unauth.as_bytes()).await?;
                        return Ok(());
                    }
                }

                self.proxy_stream_response(&mut stream, &config, &tee, is_head)
                    .await?;
                return Ok(());
            }
        }

        // Default 404 response
        let not_found = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        stream.write_all(not_found.as_bytes()).await?;
        Ok(())
    }

    async fn proxy_stream_response(
        &self,
        stream: &mut TcpStream,
        config: &StreamSessionConfig,
        tee: &Arc<StreamTee>,
        is_head: bool,
    ) -> Result<(), std::io::Error> {
        let log_url = config
            .upstream_url
            .split(['?', '#'])
            .next()
            .unwrap_or(&config.upstream_url);
        info!("Loopback relay proxying stream for: {}", log_url);

        let upstream_res = self
            .client
            .fetch_stream(
                &config.upstream_url,
                &config.headers,
                &config.site,
                config.network_mode,
            )
            .await;

        let upstream_resp = match upstream_res {
            Ok(resp) => resp,
            Err(e) => {
                error!("Upstream fetch failed: {}", e);
                let err_resp =
                    "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                stream.write_all(err_resp.as_bytes()).await?;
                return Ok(());
            }
        };

        if !upstream_resp.status().is_success() {
            let status = upstream_resp.status();
            let reason = status.canonical_reason().unwrap_or("Bad Gateway");
            warn!(
                "Upstream returned non-success status {} for {}",
                status, log_url
            );
            let err_resp = format!(
                "HTTP/1.1 {} {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                status.as_u16(),
                reason
            );
            stream.write_all(err_resp.as_bytes()).await?;
            return Ok(());
        }

        let fallback_content_type = if config.is_flv {
            "video/x-flv"
        } else {
            "application/vnd.apple.mpegurl"
        };
        let content_type = upstream_resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.split(';').next().unwrap_or(s).trim().to_string())
            .filter(|ct| {
                let lower = ct.to_ascii_lowercase();
                lower.starts_with("video/")
                    || lower.starts_with("audio/")
                    || lower == "application/vnd.apple.mpegurl"
                    || lower == "application/x-mpegurl"
                    || lower == "application/octet-stream"
            })
            .unwrap_or_else(|| fallback_content_type.to_string());

        if is_head {
            let head_headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nConnection: close\r\n\r\n",
                content_type
            );
            stream.write_all(head_headers.as_bytes()).await?;
            return Ok(());
        }

        // Send HTTP 200 OK chunked response headers to the local player (no wildcard CORS,
        // since this relay may attach site-specific cookies/headers).
        let response_headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            content_type
        );
        stream.write_all(response_headers.as_bytes()).await?;

        let mut byte_stream = upstream_resp.bytes_stream();
        let mut flv_parser = if config.is_flv {
            Some(FlvParser::new())
        } else {
            None
        };

        loop {
            let next_chunk = tokio::select! {
                _ = self.shutdown_token.cancelled() => {
                    break;
                }
                item = byte_stream.next() => item,
            };

            let Some(chunk_res) = next_chunk else {
                break;
            };

            match chunk_res {
                Ok(chunk) => {
                    if chunk.is_empty() {
                        continue;
                    }

                    // Send to Stream Tee for concurrent zero-copy recording
                    tee.broadcast(chunk.clone());

                    // If FLV, emit only complete parsed tags/headers to avoid duplicating partial bytes.
                    let out_bytes = if let Some(ref mut parser) = flv_parser {
                        parser.push(&chunk);
                        let mut fixed_buf = bytes::BytesMut::new();
                        if let Some(hdr) = parser.parse_header() {
                            fixed_buf.extend_from_slice(&hdr);
                        }
                        while let Some(tag) = parser.next_tag() {
                            fixed_buf.extend_from_slice(&FlvParser::serialize_tag(&tag));
                        }
                        if fixed_buf.is_empty() {
                            continue;
                        }
                        fixed_buf.freeze()
                    } else {
                        chunk
                    };

                    if out_bytes.is_empty() {
                        continue;
                    }

                    // Send HTTP Chunk: <hex_len>\r\n<data>\r\n
                    let hex_len = format!("{:X}\r\n", out_bytes.len());
                    if stream.write_all(hex_len.as_bytes()).await.is_err() {
                        break; // Local client disconnected
                    }
                    if stream.write_all(&out_bytes).await.is_err() {
                        break;
                    }
                    if stream.write_all(b"\r\n").await.is_err() {
                        break;
                    }
                }
                Err(e) => {
                    warn!("Stream chunk error: {}", e);
                    break;
                }
            }
        }

        // Close chunked stream
        let _ = stream.write_all(b"0\r\n\r\n").await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn read_http_response_with_headers(
        port: u16,
        path: &str,
        extra_headers: &str,
    ) -> (String, Vec<u8>) {
        let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}Connection: close\r\n\r\n",
            path, port, extra_headers
        );
        client.write_all(req.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        client.read_to_end(&mut raw).await.unwrap();
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let headers = String::from_utf8_lossy(&raw[..split]).to_string();
        let mut body = Vec::new();
        let mut rest = &raw[split + 4..];
        if headers
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
        {
            while let Some(pos) = rest.windows(2).position(|w| w == b"\r\n") {
                let size =
                    usize::from_str_radix(std::str::from_utf8(&rest[..pos]).unwrap().trim(), 16)
                        .unwrap();
                rest = &rest[pos + 2..];
                if size == 0 {
                    break;
                }
                body.extend_from_slice(&rest[..size]);
                rest = &rest[size + 2..];
            }
        } else {
            body.extend_from_slice(rest);
        }
        (headers, body)
    }

    async fn read_http_response(port: u16, path: &str) -> (String, Vec<u8>) {
        read_http_response_with_headers(port, path, "").await
    }

    #[tokio::test]
    async fn test_relay_partial_flv_framing_query_strip_and_status_propagation() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream.local_addr().unwrap().port();

        let flv_hdr = b"FLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00".to_vec();
        let flv_tag = vec![
            0x09, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x17, 0x01, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x10,
        ];
        let mut expected_flv = flv_hdr.clone();
        expected_flv.extend_from_slice(&flv_tag);

        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = upstream.accept().await.unwrap();
                let mut buf = [0u8; 1024];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("GET /forbidden ") {
                    sock.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnope").await.unwrap();
                } else {
                    sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: video/x-flv\r\nConnection: close\r\n\r\n").await.unwrap();
                    sock.write_all(&flv_hdr).await.unwrap();
                    sock.flush().await.unwrap();
                    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                    // Split FLV tag across two network chunks to ensure partial bytes are not leaked.
                    sock.write_all(&flv_tag[..7]).await.unwrap();
                    sock.flush().await.unwrap();
                    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                    sock.write_all(&flv_tag[7..]).await.unwrap();
                    sock.flush().await.unwrap();
                }
            }
        });

        let engine =
            LoopbackRelayEngine::start(ProxyConfig::default(), tokio::runtime::Handle::current())
                .await
                .unwrap();

        engine.register_session(StreamSessionConfig {
            session_id: "ok".to_string(),
            upstream_url: format!("http://127.0.0.1:{}/live.flv?token=secret", up_port),
            site: "test".to_string(),
            network_mode: NetworkMode::Direct,
            headers: HashMap::new(),
            is_flv: true,
            auth_token: None,
        });
        engine.register_session(StreamSessionConfig {
            session_id: "deny".to_string(),
            upstream_url: format!("http://127.0.0.1:{}/forbidden", up_port),
            site: "test".to_string(),
            network_mode: NetworkMode::Direct,
            headers: HashMap::new(),
            is_flv: true,
            auth_token: None,
        });

        let (hdrs_ok, body_ok) = read_http_response(engine.port(), "/stream/ok?cachebust=1").await;
        assert!(
            hdrs_ok.starts_with("HTTP/1.1 200 OK"),
            "unexpected headers: {hdrs_ok}"
        );
        assert!(!hdrs_ok
            .to_ascii_lowercase()
            .contains("access-control-allow-origin: *"));
        assert!(hdrs_ok.to_ascii_lowercase().contains("connection: close"));
        assert_eq!(
            body_ok, expected_flv,
            "partial FLV tag must not be duplicated"
        );

        let (hdrs_deny, body_deny) = read_http_response(engine.port(), "/stream/deny").await;
        assert!(
            hdrs_deny.starts_with("HTTP/1.1 403 Forbidden"),
            "unexpected headers: {hdrs_deny}"
        );
        assert!(body_deny.is_empty());

        engine.shutdown();
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn test_relay_bearer_and_query_token_auth() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream.local_addr().unwrap().port();

        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = upstream.accept().await.unwrap();
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await.unwrap();
                sock.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nConnection: close\r\n\r\n#EXTM3U\n",
                )
                .await
                .unwrap();
            }
        });

        let engine =
            LoopbackRelayEngine::start(ProxyConfig::default(), tokio::runtime::Handle::current())
                .await
                .unwrap();

        let registered_url = engine.register_session(StreamSessionConfig {
            session_id: "secured".to_string(),
            upstream_url: format!("http://127.0.0.1:{}/playlist.m3u8", up_port),
            site: "test".to_string(),
            network_mode: NetworkMode::Direct,
            headers: HashMap::new(),
            is_flv: false,
            auth_token: Some("s3cr3t-session-token".to_string()),
        });
        assert!(registered_url.ends_with("/stream/secured?token=s3cr3t-session-token"));

        // 1. Missing token -> 401
        let (hdrs_no_tok, _) = read_http_response(engine.port(), "/stream/secured").await;
        assert!(
            hdrs_no_tok.starts_with("HTTP/1.1 401 Unauthorized"),
            "expected 401 without token, got: {hdrs_no_tok}"
        );

        // 2. Wrong token -> 401
        let (hdrs_bad_tok, _) =
            read_http_response(engine.port(), "/stream/secured?token=wrong").await;
        assert!(
            hdrs_bad_tok.starts_with("HTTP/1.1 401 Unauthorized"),
            "expected 401 with wrong token, got: {hdrs_bad_tok}"
        );

        // 3. Valid Authorization: Bearer header -> 200
        let (hdrs_bearer, body_bearer) = read_http_response_with_headers(
            engine.port(),
            "/stream/secured",
            "Authorization: Bearer s3cr3t-session-token\r\n",
        )
        .await;
        assert!(
            hdrs_bearer.starts_with("HTTP/1.1 200 OK"),
            "expected 200 with bearer token, got: {hdrs_bearer}"
        );
        assert_eq!(body_bearer, b"#EXTM3U\n");

        // 4. Valid query token -> 200
        let (hdrs_query, body_query) =
            read_http_response(engine.port(), "/stream/secured?token=s3cr3t-session-token").await;
        assert!(
            hdrs_query.starts_with("HTTP/1.1 200 OK"),
            "expected 200 with query token, got: {hdrs_query}"
        );
        assert_eq!(body_query, b"#EXTM3U\n");

        engine.shutdown();
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn test_relay_adversarial_utf8_auth_oversized_headers_method_and_concurrency() {
        // Multi-byte UTF-8 Authorization header must never panic on char boundary!
        assert_eq!(
            extract_request_token("/stream/s1", &["Authorization: 中文鉴权测试123"]),
            None
        );

        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            for _ in 0..8 {
                let (mut sock, _) = upstream.accept().await.unwrap();
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await.unwrap();
                sock.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nConnection: close\r\n\r\n#EXTM3U\n",
                )
                .await
                .unwrap();
            }
        });

        let engine =
            LoopbackRelayEngine::start(ProxyConfig::default(), tokio::runtime::Handle::current())
                .await
                .unwrap();

        engine.register_session(StreamSessionConfig {
            session_id: "stress".to_string(),
            upstream_url: format!("http://127.0.0.1:{}/live.m3u8", up_port),
            site: "test".to_string(),
            network_mode: NetworkMode::Direct,
            headers: HashMap::new(),
            is_flv: false,
            auth_token: Some("tok-ok".to_string()),
        });

        // 1. Multi-byte UTF-8 Authorization header -> 401 (no panic)
        let (hdrs_utf8, _) = read_http_response_with_headers(
            engine.port(),
            "/stream/stress",
            "Authorization: 中文边界测试头\r\n",
        )
        .await;
        assert!(hdrs_utf8.starts_with("HTTP/1.1 401 Unauthorized"));

        // 2. Oversized headers (>16 KiB without \r\n\r\n) -> 431
        {
            let mut client = TcpStream::connect(("127.0.0.1", engine.port()))
                .await
                .unwrap();
            let huge = format!(
                "GET /stream/stress HTTP/1.1\r\nX-Pad: {}",
                "A".repeat(17_000)
            );
            client.write_all(huge.as_bytes()).await.unwrap();
            let mut raw = Vec::new();
            client.read_to_end(&mut raw).await.unwrap();
            let resp = String::from_utf8_lossy(&raw);
            assert!(
                resp.starts_with("HTTP/1.1 431"),
                "expected 431 for oversized headers, got: {resp}"
            );
        }

        // 3. Disallowed HTTP method (POST) -> 405
        {
            let mut client = TcpStream::connect(("127.0.0.1", engine.port()))
                .await
                .unwrap();
            client
                .write_all(b"POST /stream/stress HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                .await
                .unwrap();
            let mut raw = Vec::new();
            client.read_to_end(&mut raw).await.unwrap();
            let resp = String::from_utf8_lossy(&raw);
            assert!(
                resp.starts_with("HTTP/1.1 405"),
                "expected 405 for POST, got: {resp}"
            );
        }

        // 4. Path traversal -> 404
        let (hdrs_trav, _) = read_http_response(engine.port(), "/stream/../etc/passwd").await;
        assert!(hdrs_trav.starts_with("HTTP/1.1 404 Not Found"));

        // 5. 8 concurrent clients streaming simultaneously
        let mut handles = Vec::new();
        for _ in 0..8 {
            let port = engine.port();
            handles.push(tokio::spawn(async move {
                read_http_response(port, "/stream/stress?token=tok-ok").await
            }));
        }
        for h in handles {
            let (hdrs, body) = h.await.unwrap();
            assert!(hdrs.starts_with("HTTP/1.1 200 OK"));
            assert_eq!(body, b"#EXTM3U\n");
        }

        engine.shutdown();
        srv.await.unwrap();
    }
}
