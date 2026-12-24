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
use crate::tls_client::{NetworkMode, ProxyConfig, StealthTlsClient, TlsClientError};

/// Upstream Live Stream Configuration passed from Dart
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamSessionConfig {
    pub session_id: String,
    pub upstream_url: String,
    pub site: String,
    pub network_mode: NetworkMode,
    pub headers: HashMap<String, String>,
    pub is_flv: bool,
}

/// An active registered stream session
struct ActiveSession {
    config: StreamSessionConfig,
    tee: Arc<StreamTee>,
    record_cancel: Option<CancellationToken>,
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
        let tee = Arc::new(StreamTee::new(256));

        let active = ActiveSession {
            config,
            tee,
            record_cancel: None,
        };

        self.sessions.write().insert(session_id, active);
        format!("http://127.0.0.1:{}{}", self.port, path)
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

    async fn handle_client(&self, mut stream: TcpStream, _peer: SocketAddr) -> Result<(), std::io::Error> {
        let mut req_buf = Vec::with_capacity(2048);
        let mut tmp = [0u8; 2048];
        const MAX_HEADER_BYTES: usize = 16 * 1024;
        loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Ok(());
            }
            req_buf.extend_from_slice(&tmp[..n]);
            if req_buf.windows(4).any(|w| w == b"\r\n\r\n") || req_buf.len() >= MAX_HEADER_BYTES {
                break;
            }
        }

        let request_str = String::from_utf8_lossy(&req_buf);
        let mut lines = request_str.lines();
        let request_line = match lines.next() {
            Some(l) => l,
            None => return Ok(()),
        };

        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("GET");
        let raw_path = parts.next().unwrap_or("/");
        let path = raw_path.split(['?', '#']).next().unwrap_or(raw_path);
        let is_head = method.eq_ignore_ascii_case("HEAD");

        // Match /stream/<session_id>
        if let Some(session_id) = path.strip_prefix("/stream/") {
            let session_info = {
                let map = self.sessions.read();
                map.get(session_id).map(|s| (s.config.clone(), s.tee.clone()))
            };

            if let Some((config, tee)) = session_info {
                self.proxy_stream_response(&mut stream, &config, &tee, is_head).await?;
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
            Err(TlsClientError::SecurityPolicy(msg)) => {
                warn!("Relay SSRF policy blocked upstream {}: {}", log_url, msg);
                let err_resp =
                    "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                stream.write_all(err_resp.as_bytes()).await?;
                return Ok(());
            }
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
            warn!("Upstream returned non-success status {} for {}", status, log_url);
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

    async fn read_http_response(port: u16, path: &str) -> (String, Vec<u8>) {
        let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!("GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", path, port);
        client.write_all(req.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        client.read_to_end(&mut raw).await.unwrap();
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let headers = String::from_utf8_lossy(&raw[..split]).to_string();
        let mut body = Vec::new();
        let mut rest = &raw[split + 4..];
        if headers.to_ascii_lowercase().contains("transfer-encoding: chunked") {
            while let Some(pos) = rest.windows(2).position(|w| w == b"\r\n") {
                let size = usize::from_str_radix(
                    std::str::from_utf8(&rest[..pos]).unwrap().trim(),
                    16,
                )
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

    #[tokio::test]
    async fn test_relay_partial_flv_framing_query_strip_and_status_propagation() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream.local_addr().unwrap().port();

        let flv_hdr = b"FLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00".to_vec();
        let flv_tag = vec![
            0x09, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x17, 0x01, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x10,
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

        let engine = LoopbackRelayEngine::start(
            ProxyConfig {
                outbound_policy: crate::ssrf::OutboundPolicy::AllowLoopback,
                ..ProxyConfig::default()
            },
            tokio::runtime::Handle::current(),
        )
        .await
        .unwrap();

        engine.register_session(StreamSessionConfig {
            session_id: "ok".to_string(),
            upstream_url: format!("http://127.0.0.1:{}/live.flv?token=secret", up_port),
            site: "test".to_string(),
            network_mode: NetworkMode::Direct,
            headers: HashMap::new(),
            is_flv: true,
        });
        engine.register_session(StreamSessionConfig {
            session_id: "deny".to_string(),
            upstream_url: format!("http://127.0.0.1:{}/forbidden", up_port),
            site: "test".to_string(),
            network_mode: NetworkMode::Direct,
            headers: HashMap::new(),
            is_flv: true,
        });

        let (hdrs_ok, body_ok) = read_http_response(engine.port(), "/stream/ok?cachebust=1").await;
        assert!(hdrs_ok.starts_with("HTTP/1.1 200 OK"), "unexpected headers: {hdrs_ok}");
        assert!(!hdrs_ok.to_ascii_lowercase().contains("access-control-allow-origin: *"));
        assert!(hdrs_ok.to_ascii_lowercase().contains("connection: close"));
        assert_eq!(body_ok, expected_flv, "partial FLV tag must not be duplicated");

        let (hdrs_deny, body_deny) = read_http_response(engine.port(), "/stream/deny").await;
        assert!(hdrs_deny.starts_with("HTTP/1.1 403 Forbidden"), "unexpected headers: {hdrs_deny}");
        assert!(body_deny.is_empty());

        engine.shutdown();
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn test_relay_strict_ssrf_blocks_loopback_upstream() {
        let engine = LoopbackRelayEngine::start(
            ProxyConfig::default(),
            tokio::runtime::Handle::current(),
        )
        .await
        .unwrap();

        engine.register_session(StreamSessionConfig {
            session_id: "ssrf".to_string(),
            upstream_url: "http://127.0.0.1:9999/internal".to_string(),
            site: "test".to_string(),
            network_mode: NetworkMode::Direct,
            headers: HashMap::new(),
            is_flv: false,
        });

        let (hdrs, body) = read_http_response(engine.port(), "/stream/ssrf").await;
        assert!(hdrs.starts_with("HTTP/1.1 403 Forbidden"), "got: {hdrs}");
        assert!(body.is_empty());
        engine.shutdown();
    }
}
