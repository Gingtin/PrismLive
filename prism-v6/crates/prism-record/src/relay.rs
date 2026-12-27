use std::collections::{HashMap, HashSet};
use std::io::IoSlice;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use bytes::Bytes;
use futures_util::StreamExt;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};
use url::Url;

use crate::failover::{CdnLine, FailoverPool, DEFAULT_STALL_TIMEOUT_MS};
use crate::remuxer::{FlvParser, TAG_TYPE_SCRIPT, TAG_TYPE_VIDEO};
use crate::stream_tee::{FlvBootstrapHeaders, RecordConfig, StreamTee};
use prism_net::tls_client::{NetworkMode, ProxyConfig, StealthTlsClient, TlsClientError};

const MAX_PLAYLIST_BYTES: usize = 4 * 1024 * 1024;
const MAX_HLS_URL_LEN: usize = 8192;
const DEFAULT_LEASE_LEAD_MS: i64 = 30_000;
const BITRATE_WINDOW_MS: u64 = 3_000;
const SLOW_WINDOWS_BEFORE_FAILOVER: u32 = 2;

/// Optional per-URL dynamic header hook (e.g. Niconico path-scoped media cookies).
pub type HeaderProvider = Arc<dyn Fn(&str) -> HashMap<String, String> + Send + Sync>;

/// Optional proactive lease renewal hook invoked when a signed CDN URL nears expiry.
/// Receives `line_id` and returns `Some((new_url, new_expires_at_ms))` when renewed.
pub type LeaseRefresher = Arc<dyn Fn(&str) -> Option<(String, Option<i64>)> + Send + Sync>;

/// Lightweight event emitted by [`LoopbackRelayEngine`] on failover, error, or recording changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RelayEvent {
    Failover {
        session_id: String,
        from_line_id: String,
        to_line_id: String,
        reason: String,
    },
    Error {
        session_id: String,
        message: String,
    },
    RecordingChanged {
        session_id: String,
        active: bool,
        message: String,
    },
}

/// Optional observer hook for streaming relay lifecycle events to UI/IPC layers.
pub type RelayEventHook = Arc<dyn Fn(RelayEvent) + Send + Sync>;

/// Lightweight telemetry snapshot for a loopback relay session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelaySessionStats {
    pub bytes_transferred: u64,
    pub active_line_id: String,
    pub failover_count: u32,
    pub last_error: Option<String>,
    #[serde(default)]
    pub recording_active: bool,
    #[serde(default)]
    pub recording_error: Option<String>,
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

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
    /// Ordered backup CDN URLs for automatic failover on upstream error or stall.
    #[serde(default)]
    pub backup_urls: Vec<String>,
    /// Optional override for the no-bytes stall watchdog timeout (milliseconds).
    #[serde(default)]
    pub stall_timeout_ms: Option<u64>,
    /// Optional sustained minimum bitrate (bits/sec). When backup lines exist and throughput
    /// stays below this floor across two consecutive windows, the relay fails over automatically.
    #[serde(default)]
    pub min_bitrate_bps: Option<u64>,
    /// Optional epoch-millisecond expiry for the primary stream URL (for proactive renewal).
    #[serde(default)]
    pub expires_at_ms: Option<i64>,
    /// Optional lead window (milliseconds) before expiry to trigger proactive renewal.
    #[serde(default)]
    pub lease_lead_ms: Option<i64>,
}

/// An active registered stream session
struct ActiveSession {
    route_config: Arc<RwLock<StreamSessionConfig>>,
    route_epoch: Arc<AtomicU64>,
    route_notify: Arc<Notify>,
    last_hls_epoch: Arc<AtomicU64>,
    tee: Arc<StreamTee>,
    failover: Arc<Mutex<FailoverPool>>,
    header_provider: Option<HeaderProvider>,
    lease_refresher: Option<LeaseRefresher>,
    current_expires_at_ms: Arc<Mutex<Option<i64>>>,
    cached_header: Arc<Mutex<Option<Bytes>>>,
    cached_metadata: Arc<Mutex<Option<Bytes>>>,
    cached_video_seq: Arc<Mutex<Option<Bytes>>>,
    bytes_transferred: Arc<AtomicU64>,
    failover_count: Arc<AtomicU32>,
    active_line_id: Arc<Mutex<String>>,
    last_error: Arc<Mutex<Option<String>>>,
    recording_error: Arc<Mutex<Option<String>>>,
    record_cancel: Option<CancellationToken>,
}

fn resolve_session_headers(
    config: &StreamSessionConfig,
    provider: Option<&HeaderProvider>,
    target_url: &str,
    range_header: Option<&str>,
) -> HashMap<String, String> {
    let mut headers = config.headers.clone();
    if let Some(p) = provider {
        for (k, v) in p(target_url) {
            headers.insert(k, v);
        }
    }
    if let Some(range) = range_header {
        headers.insert("range".to_string(), range.to_string());
    }
    headers
}

fn is_hls_playlist(content_type: &str, url: &str) -> bool {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("mpegurl") {
        return true;
    }
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.to_ascii_lowercase().ends_with(".m3u8")
}

const SAFE_HLS_EXTENSIONS: &[&str] = &[
    ".m3u8", ".mp4", ".m4s", ".cmfv", ".cmfa", ".ts", ".aac", ".key",
];

fn extract_safe_hls_ext(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    for &ext in SAFE_HLS_EXTENSIONS {
        if lower.ends_with(ext) {
            return ext;
        }
    }
    ""
}

fn encode_hls_target(
    session_id: &str,
    base: &Url,
    raw_uri: &str,
    auth_token: Option<&str>,
) -> Option<String> {
    let resolved = base.join(raw_uri.trim()).ok()?;
    if resolved.scheme() != "http" && resolved.scheme() != "https" {
        return None;
    }
    let s = resolved.as_str();
    if s.len() > MAX_HLS_URL_LEN {
        return None;
    }
    let ext = extract_safe_hls_ext(resolved.path());
    let b64 = URL_SAFE_NO_PAD.encode(s.as_bytes());
    let suffix = auth_token
        .filter(|t| !t.is_empty())
        .map(|t| format!("?token={t}"))
        .unwrap_or_default();
    Some(format!("/hls/{session_id}/{b64}{ext}{suffix}"))
}

/// Rewrites every URI line and `URI="..."` tag attribute inside an HLS playlist so all
/// variant playlists, segments, and keys flow back through this relay with headers/failover.
pub fn rewrite_hls_manifest(
    manifest: &str,
    base_url: &str,
    session_id: &str,
    auth_token: Option<&str>,
) -> String {
    let Ok(base) = Url::parse(base_url) else {
        return manifest.to_string();
    };
    let mut out = String::with_capacity(manifest.len().saturating_add(256));
    let mut first = true;
    for raw_line in manifest.split('\n') {
        if !first {
            out.push('\n');
        }
        first = false;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let has_cr = raw_line.ends_with('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() {
            out.push_str(line);
        } else if trimmed.starts_with('#') {
            if trimmed.contains("URI=\"") {
                let mut rest = line;
                while let Some(pos) = rest.find("URI=\"") {
                    out.push_str(&rest[..pos + 5]);
                    let after = &rest[pos + 5..];
                    if let Some(end_q) = after.find('"') {
                        let orig = &after[..end_q];
                        if let Some(rewritten) =
                            encode_hls_target(session_id, &base, orig, auth_token)
                        {
                            out.push_str(&rewritten);
                        } else {
                            out.push_str(orig);
                        }
                        rest = &after[end_q..];
                    } else {
                        out.push_str(after);
                        rest = "";
                        break;
                    }
                }
                out.push_str(rest);
            } else {
                out.push_str(line);
            }
        } else if let Some(rewritten) = encode_hls_target(session_id, &base, trimmed, auth_token) {
            out.push_str(&rewritten);
        } else {
            out.push_str(line);
        }
        if has_cr {
            out.push('\r');
        }
    }
    out
}

async fn write_chunk(stream: &mut TcpStream, data: &[u8]) -> Result<(), std::io::Error> {
    let hex_len = format!("{:X}\r\n", data.len());
    let mut bufs = [
        IoSlice::new(hex_len.as_bytes()),
        IoSlice::new(data),
        IoSlice::new(b"\r\n"),
    ];
    let mut idx = 0usize;
    let mut offset = 0usize;
    while idx < bufs.len() {
        let written = {
            let mut active = Vec::with_capacity(bufs.len() - idx);
            active.push(IoSlice::new(&bufs[idx][offset..]));
            for slice in &bufs[idx + 1..] {
                active.push(IoSlice::new(slice));
            }
            stream.write_vectored(&active).await?
        };
        if written == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "failed to write chunked frame",
            ));
        }
        let mut rem = written;
        while idx < bufs.len() && rem > 0 {
            let left = bufs[idx].len() - offset;
            if rem >= left {
                rem -= left;
                idx += 1;
                offset = 0;
            } else {
                offset += rem;
                rem = 0;
            }
        }
        let _ = &mut bufs;
    }
    Ok(())
}

fn client_wants_close(header_lines: &[&str]) -> bool {
    header_lines.iter().any(|line| {
        line.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("connection") && v.trim().eq_ignore_ascii_case("close")
        })
    })
}

fn extract_range_header<'a>(header_lines: &[&'a str]) -> Option<&'a str> {
    header_lines.iter().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        if k.trim().eq_ignore_ascii_case("range") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
        None
    })
}

struct SessionContext {
    config: StreamSessionConfig,
    route_config: Arc<RwLock<StreamSessionConfig>>,
    route_epoch: Arc<AtomicU64>,
    route_notify: Arc<Notify>,
    last_hls_epoch: Arc<AtomicU64>,
    tee: Arc<StreamTee>,
    failover: Arc<Mutex<FailoverPool>>,
    header_provider: Option<HeaderProvider>,
    lease_refresher: Option<LeaseRefresher>,
    current_expires_at_ms: Arc<Mutex<Option<i64>>>,
    cached_header: Arc<Mutex<Option<Bytes>>>,
    cached_metadata: Arc<Mutex<Option<Bytes>>>,
    cached_video_seq: Arc<Mutex<Option<Bytes>>>,
    bytes_transferred: Arc<AtomicU64>,
    failover_count: Arc<AtomicU32>,
    active_line_id: Arc<Mutex<String>>,
    last_error: Arc<Mutex<Option<String>>>,
}

fn build_failover_pool(config: &StreamSessionConfig) -> FailoverPool {
    let mut lines = Vec::with_capacity(1 + config.backup_urls.len());
    lines.push(CdnLine::new("primary", &config.upstream_url, 0));
    for (idx, url) in config.backup_urls.iter().enumerate() {
        let trimmed = url.trim();
        if !trimmed.is_empty() {
            let prio = u8::try_from(idx.saturating_add(1)).unwrap_or(u8::MAX);
            lines.push(CdnLine::new(format!("backup_{idx}"), trimmed, prio));
        }
    }
    FailoverPool::new(lines)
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
    client: RwLock<Arc<StealthTlsClient>>,
    sessions: Arc<RwLock<HashMap<String, ActiveSession>>>,
    event_hook: RwLock<Option<RelayEventHook>>,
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

        let client = RwLock::new(Arc::new(
            StealthTlsClient::new(proxy_config)
                .map_err(|e| std::io::Error::other(e.to_string()))?,
        ));

        let sessions = Arc::new(RwLock::new(HashMap::new()));
        let shutdown_token = CancellationToken::new();

        let engine = Arc::new(Self {
            port,
            client,
            sessions: sessions.clone(),
            event_hook: RwLock::new(None),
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

    /// Hot-swaps the upstream TLS/proxy client without closing the loopback TCP listener
    /// or interrupting active recordings.
    pub fn update_proxy(&self, proxy_config: ProxyConfig) -> Result<(), String> {
        let next = StealthTlsClient::new(proxy_config).map_err(|e| e.to_string())?;
        *self.client.write() = Arc::new(next);
        Ok(())
    }

    pub fn is_running(&self) -> bool {
        !self.shutdown_token.is_cancelled()
    }

    pub fn set_event_hook(&self, hook: Option<RelayEventHook>) {
        *self.event_hook.write() = hook;
    }

    fn emit_event(&self, event: RelayEvent) {
        let hook = self.event_hook.read().clone();
        if let Some(cb) = hook {
            cb(event);
        }
    }

    pub fn active_recordings(&self) -> Vec<String> {
        let map = self.sessions.read();
        let mut ids: Vec<String> = map
            .iter()
            .filter(|(_, s)| {
                s.recording_error.lock().is_none()
                    && (s.record_cancel.is_some() || s.tee.is_recording())
            })
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
    }

    pub fn register_session(&self, config: StreamSessionConfig) -> String {
        self.register_session_with_provider(config, None)
    }

    /// Registers a session with an optional dynamic per-URL header provider (e.g. path-scoped cookies).
    pub fn register_session_with_provider(
        &self,
        config: StreamSessionConfig,
        header_provider: Option<HeaderProvider>,
    ) -> String {
        self.register_session_with_hooks(config, header_provider, None)
    }

    /// Registers a session with optional dynamic header provider and proactive lease refresher.
    pub fn register_session_with_hooks(
        &self,
        config: StreamSessionConfig,
        header_provider: Option<HeaderProvider>,
        lease_refresher: Option<LeaseRefresher>,
    ) -> String {
        let path = format!("/stream/{}", config.session_id);
        let session_id = config.session_id.clone();
        let initial_exp = config.expires_at_ms;
        let token_suffix = config
            .auth_token
            .as_deref()
            .filter(|t| !t.is_empty())
            .map(|t| format!("?token={t}"))
            .unwrap_or_default();
        let tee = Arc::new(StreamTee::new(256));
        let failover = Arc::new(Mutex::new(build_failover_pool(&config)));

        let active = ActiveSession {
            route_config: Arc::new(RwLock::new(config)),
            route_epoch: Arc::new(AtomicU64::new(1)),
            route_notify: Arc::new(Notify::new()),
            last_hls_epoch: Arc::new(AtomicU64::new(0)),
            tee,
            failover,
            header_provider,
            lease_refresher,
            current_expires_at_ms: Arc::new(Mutex::new(initial_exp)),
            cached_header: Arc::new(Mutex::new(None)),
            cached_metadata: Arc::new(Mutex::new(None)),
            cached_video_seq: Arc::new(Mutex::new(None)),
            bytes_transferred: Arc::new(AtomicU64::new(0)),
            failover_count: Arc::new(AtomicU32::new(0)),
            active_line_id: Arc::new(Mutex::new("primary".to_string())),
            last_error: Arc::new(Mutex::new(None)),
            recording_error: Arc::new(Mutex::new(None)),
            record_cancel: None,
        };

        self.sessions.write().insert(session_id, active);
        format!("http://127.0.0.1:{}{}{}", self.port, path, token_suffix)
    }

    /// Atomically hot-swaps the upstream CDN URL / backup lines / headers for an active relay session
    /// without dropping the local loopback socket or interrupting an active recording.
    pub fn switch_upstream_route(
        &self,
        session_id: &str,
        upstream_url: String,
        backup_urls: Vec<String>,
        headers: HashMap<String, String>,
        expires_at_ms: Option<i64>,
    ) -> bool {
        if upstream_url.trim().is_empty() {
            return false;
        }
        let switched = {
            let map = self.sessions.read();
            let Some(session) = map.get(session_id) else {
                return false;
            };
            let new_pool = {
                let mut cfg = session.route_config.write();
                cfg.upstream_url = upstream_url;
                cfg.backup_urls = backup_urls;
                if !headers.is_empty() {
                    cfg.headers = headers;
                }
                cfg.expires_at_ms = expires_at_ms;
                build_failover_pool(&cfg)
            };
            *session.failover.lock() = new_pool;
            *session.current_expires_at_ms.lock() = expires_at_ms;
            *session.last_error.lock() = None;
            session.route_epoch.fetch_add(1, Ordering::SeqCst);
            session.route_notify.notify_waiters();
            true
        };
        if switched {
            self.emit_event(RelayEvent::Failover {
                session_id: session_id.to_string(),
                from_line_id: "active".to_string(),
                to_line_id: "primary".to_string(),
                reason: "route_hot_switch".to_string(),
            });
        }
        switched
    }

    /// Returns lightweight telemetry for an active relay session.
    pub fn session_stats(&self, session_id: &str) -> Option<RelaySessionStats> {
        let map = self.sessions.read();
        let s = map.get(session_id)?;
        let stats = RelaySessionStats {
            bytes_transferred: s.bytes_transferred.load(Ordering::Relaxed),
            active_line_id: s.active_line_id.lock().clone(),
            failover_count: s.failover_count.load(Ordering::Relaxed),
            last_error: s.last_error.lock().clone(),
            recording_active: s.tee.is_recording(),
            recording_error: s.recording_error.lock().clone(),
        };
        Some(stats)
    }

    pub fn unregister_session(&self, session_id: &str) {
        let was_recording = {
            let mut map = self.sessions.write();
            if let Some(mut session) = map.remove(session_id) {
                if let Some(cancel) = session.record_cancel.take() {
                    cancel.cancel();
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if was_recording {
            self.emit_event(RelayEvent::RecordingChanged {
                session_id: session_id.to_string(),
                active: false,
                message: "会话关闭，已停止录制".to_string(),
            });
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
        let started = {
            let mut map = self.sessions.write();
            if let Some(session) = map.get_mut(session_id) {
                if session.record_cancel.is_some() && session.tee.is_recording() {
                    return false; // Already recording
                }
                let cancel = CancellationToken::new();
                session.record_cancel = Some(cancel.clone());
                *session.recording_error.lock() = None;

                let config = RecordConfig {
                    output_dir,
                    file_prefix,
                    max_slice_duration_secs,
                    max_slice_bytes,
                };

                let sid_owned = session_id.to_string();
                let sessions_ref = Arc::clone(&self.sessions);
                let rec_err_slot = Arc::clone(&session.recording_error);
                let last_err_slot = Arc::clone(&session.last_error);
                let hook_snapshot = self.event_hook.read().clone();
                let on_err: crate::stream_tee::RecordErrorHook =
                    Arc::new(move |err_msg: String| {
                        *rec_err_slot.lock() = Some(err_msg.clone());
                        *last_err_slot.lock() = Some(format!("recording error: {err_msg}"));
                        if let Some(s) = sessions_ref.write().get_mut(&sid_owned) {
                            s.record_cancel = None;
                        }
                        if let Some(ref cb) = hook_snapshot {
                            cb(RelayEvent::RecordingChanged {
                                session_id: sid_owned.clone(),
                                active: false,
                                message: format!("录制写入异常：{err_msg}"),
                            });
                        }
                    });

                let is_flv = session.route_config.read().is_flv;
                if is_flv {
                    session.tee.start_recording_preparsed_with_hook(
                        config,
                        FlvBootstrapHeaders {
                            header: session.cached_header.lock().clone(),
                            metadata: session.cached_metadata.lock().clone(),
                            video_seq: session.cached_video_seq.lock().clone(),
                        },
                        cancel,
                        &self.rt_handle,
                        Some(on_err),
                    );
                } else {
                    session.tee.start_hls_recording_with_hook(
                        config,
                        cancel,
                        &self.rt_handle,
                        Some(on_err),
                    );
                }
                true
            } else {
                false
            }
        };
        if started {
            self.emit_event(RelayEvent::RecordingChanged {
                session_id: session_id.to_string(),
                active: true,
                message: "已开始录制".to_string(),
            });
        }
        started
    }

    pub fn stop_record(&self, session_id: &str) -> bool {
        let stopped = {
            let mut map = self.sessions.write();
            if let Some(session) = map.get_mut(session_id) {
                if let Some(cancel) = session.record_cancel.take() {
                    cancel.cancel();
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if stopped {
            self.emit_event(RelayEvent::RecordingChanged {
                session_id: session_id.to_string(),
                active: false,
                message: "已停止录制".to_string(),
            });
        }
        stopped
    }

    pub fn is_recording(&self, session_id: &str) -> bool {
        let map = self.sessions.read();
        map.get(session_id)
            .map(|s| s.tee.is_recording())
            .unwrap_or(false)
    }

    pub fn shutdown(&self) {
        self.shutdown_token.cancel();
        let stopped_ids: Vec<String> = {
            let mut map = self.sessions.write();
            let mut ids = Vec::new();
            for (id, mut session) in map.drain() {
                if let Some(cancel) = session.record_cancel.take() {
                    cancel.cancel();
                    ids.push(id);
                }
            }
            ids
        };
        for session_id in stopped_ids {
            self.emit_event(RelayEvent::RecordingChanged {
                session_id,
                active: false,
                message: "中继关闭，已停止录制".to_string(),
            });
        }
    }

    fn lookup_session_ctx(&self, session_id: &str) -> Option<SessionContext> {
        let map = self.sessions.read();
        let s = map.get(session_id)?;
        let snapshot_cfg = s.route_config.read().clone();
        Some(SessionContext {
            config: snapshot_cfg,
            route_config: s.route_config.clone(),
            route_epoch: s.route_epoch.clone(),
            route_notify: s.route_notify.clone(),
            last_hls_epoch: s.last_hls_epoch.clone(),
            tee: s.tee.clone(),
            failover: s.failover.clone(),
            header_provider: s.header_provider.clone(),
            lease_refresher: s.lease_refresher.clone(),
            current_expires_at_ms: s.current_expires_at_ms.clone(),
            cached_header: s.cached_header.clone(),
            cached_metadata: s.cached_metadata.clone(),
            cached_video_seq: s.cached_video_seq.clone(),
            bytes_transferred: s.bytes_transferred.clone(),
            failover_count: s.failover_count.clone(),
            active_line_id: s.active_line_id.clone(),
            last_error: s.last_error.clone(),
        })
    }

    async fn handle_client(
        &self,
        mut stream: TcpStream,
        _peer: SocketAddr,
    ) -> Result<(), std::io::Error> {
        let _ = stream.set_nodelay(true);
        const MAX_HEADER_BYTES: usize = 16 * 1024;
        let mut req_buf = Vec::with_capacity(2048);
        let mut tmp = [0u8; 2048];

        loop {
            req_buf.clear();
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
            let close_after = client_wants_close(&header_lines);
            let range_header = extract_range_header(&header_lines).map(ToString::to_string);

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

            if let Some(session_id) = path.strip_prefix("/stream/") {
                if let Some(ctx) = self.lookup_session_ctx(session_id) {
                    if !authorize_request(&ctx.config, raw_path, &header_lines) {
                        let unauth = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        stream.write_all(unauth.as_bytes()).await?;
                        return Ok(());
                    }
                    let keep_open = self
                        .proxy_stream_response(
                            &mut stream,
                            &ctx,
                            is_head,
                            close_after,
                            range_header.as_deref(),
                        )
                        .await?;
                    if !keep_open || close_after {
                        return Ok(());
                    }
                    continue;
                }
            } else if let Some(rest) = path.strip_prefix("/hls/") {
                if let Some((session_id, encoded)) = rest.split_once('/') {
                    if let Some(ctx) = self.lookup_session_ctx(session_id) {
                        if !authorize_request(&ctx.config, raw_path, &header_lines) {
                            let unauth = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                            stream.write_all(unauth.as_bytes()).await?;
                            return Ok(());
                        }
                        let keep_open = self
                            .proxy_hls_subresource(
                                &mut stream,
                                &ctx,
                                encoded,
                                is_head,
                                close_after,
                                range_header.as_deref(),
                            )
                            .await?;
                        if !keep_open || close_after {
                            return Ok(());
                        }
                        continue;
                    }
                }
            }

            let not_found =
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            stream.write_all(not_found.as_bytes()).await?;
            return Ok(());
        }
    }

    async fn proxy_hls_subresource(
        &self,
        stream: &mut TcpStream,
        ctx: &SessionContext,
        encoded_target: &str,
        is_head: bool,
        close_after: bool,
        range_header: Option<&str>,
    ) -> Result<bool, std::io::Error> {
        let stripped_target = encoded_target
            .split_once('.')
            .map(|(head, _)| head)
            .unwrap_or(encoded_target);
        let Ok(decoded_bytes) = URL_SAFE_NO_PAD.decode(stripped_target.as_bytes()) else {
            stream
                .write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await?;
            return Ok(false);
        };
        let Ok(target_url) = String::from_utf8(decoded_bytes) else {
            stream
                .write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await?;
            return Ok(false);
        };
        if target_url.len() > MAX_HLS_URL_LEN
            || !(target_url.starts_with("http://") || target_url.starts_with("https://"))
        {
            stream
                .write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await?;
            return Ok(false);
        }
        let req_headers = resolve_session_headers(
            &ctx.config,
            ctx.header_provider.as_ref(),
            &target_url,
            range_header,
        );
        let http_client = Arc::clone(&self.client.read());
        let resp = match http_client
            .fetch_stream(
                &target_url,
                &req_headers,
                &ctx.config.site,
                ctx.config.network_mode,
            )
            .await
        {
            Ok(r) => r,
            Err(TlsClientError::SecurityPolicy(_)) => {
                stream
                    .write_all(
                        b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await?;
                return Ok(false);
            }
            Err(e) => {
                *ctx.last_error.lock() = Some(e.to_string());
                stream
                    .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await?;
                return Ok(false);
            }
        };
        let status = resp.status();
        if !status.is_success() && status.as_u16() != 206 {
            let reason = status.canonical_reason().unwrap_or("Bad Gateway");
            let err_resp = format!(
                "HTTP/1.1 {} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                status.as_u16()
            );
            stream.write_all(err_resp.as_bytes()).await?;
            return Ok(false);
        }
        let final_url = resp.url().to_string();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.split(';').next().unwrap_or(s).trim().to_string())
            .unwrap_or_else(|| "application/octet-stream".to_string());
        let conn_hdr = if close_after { "close" } else { "keep-alive" };

        if is_hls_playlist(&content_type, &final_url) {
            if is_head {
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: 0\r\nConnection: {conn_hdr}\r\n\r\n"
                );
                stream.write_all(hdr.as_bytes()).await?;
                return Ok(!close_after);
            }
            let body = read_bounded_playlist(resp).await?;
            if let Ok(text) = std::str::from_utf8(&body) {
                if text.trim_start().starts_with("#EXTM3U") {
                    let rewritten = rewrite_hls_manifest(
                        text,
                        &final_url,
                        &ctx.config.session_id,
                        ctx.config.auth_token.as_deref(),
                    );
                    let out = rewritten.as_bytes();
                    ctx.bytes_transferred
                        .fetch_add(out.len() as u64, Ordering::Relaxed);
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: {conn_hdr}\r\n\r\n",
                        out.len()
                    );
                    stream.write_all(hdr.as_bytes()).await?;
                    stream.write_all(out).await?;
                    return Ok(!close_after);
                }
            }
            ctx.bytes_transferred
                .fetch_add(body.len() as u64, Ordering::Relaxed);
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: {conn_hdr}\r\n\r\n",
                body.len()
            );
            stream.write_all(hdr.as_bytes()).await?;
            stream.write_all(&body).await?;
            return Ok(!close_after);
        }

        let content_len = resp.content_length();
        let content_range_hdr = resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .map(|v| format!("Content-Range: {}\r\n", v.trim()))
            .unwrap_or_default();
        let accept_ranges_hdr = resp
            .headers()
            .get(reqwest::header::ACCEPT_RANGES)
            .and_then(|v| v.to_str().ok())
            .map(|v| format!("Accept-Ranges: {}\r\n", v.trim()))
            .unwrap_or_default();
        let status_code = status.as_u16();
        let status_reason = status.canonical_reason().unwrap_or("OK");
        if is_head {
            let hdr = match content_len {
                Some(len) => format!(
                    "HTTP/1.1 {status_code} {status_reason}\r\nContent-Type: {content_type}\r\n{content_range_hdr}{accept_ranges_hdr}Content-Length: {len}\r\nConnection: {conn_hdr}\r\n\r\n"
                ),
                None => format!(
                    "HTTP/1.1 {status_code} {status_reason}\r\nContent-Type: {content_type}\r\n{content_range_hdr}{accept_ranges_hdr}Connection: close\r\n\r\n"
                ),
            };
            stream.write_all(hdr.as_bytes()).await?;
            return Ok(!close_after && content_len.is_some());
        }

        let use_keep_alive = content_len.is_some() && !close_after;
        let hdr = match content_len {
            Some(len) => format!(
                "HTTP/1.1 {status_code} {status_reason}\r\nContent-Type: {content_type}\r\n{content_range_hdr}{accept_ranges_hdr}Content-Length: {len}\r\nConnection: {}\r\n\r\n",
                if use_keep_alive {
                    "keep-alive"
                } else {
                    "close"
                }
            ),
            None => format!(
                "HTTP/1.1 {status_code} {status_reason}\r\nContent-Type: {content_type}\r\n{content_range_hdr}{accept_ranges_hdr}Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
            ),
        };
        stream.write_all(hdr.as_bytes()).await?;
        let mut byte_stream = resp.bytes_stream();
        let mut seg_buf = if ctx.tee.is_recording() && !ctx.config.is_flv {
            Some(bytes::BytesMut::new())
        } else {
            None
        };
        while let Some(chunk_res) = byte_stream.next().await {
            let Ok(chunk) = chunk_res else {
                return Ok(false);
            };
            if chunk.is_empty() {
                continue;
            }
            ctx.bytes_transferred
                .fetch_add(chunk.len() as u64, Ordering::Relaxed);
            if let Some(ref mut sb) = seg_buf {
                if sb.len().saturating_add(chunk.len()) <= 16 * 1024 * 1024 {
                    sb.extend_from_slice(&chunk);
                }
            }
            let write_res = if content_len.is_some() {
                stream.write_all(&chunk).await
            } else {
                write_chunk(stream, &chunk).await
            };
            if write_res.is_err() {
                return Ok(false);
            }
        }
        if content_len.is_none() {
            let _ = stream.write_all(b"0\r\n\r\n").await;
        }
        if let Some(sb) = seg_buf.filter(|b| !b.is_empty()) {
            let cur_ep = ctx.route_epoch.load(Ordering::SeqCst);
            let prev_ep = ctx.last_hls_epoch.swap(cur_ep, Ordering::SeqCst);
            let discontinuity = prev_ep != 0 && prev_ep != cur_ep;
            ctx.tee
                .broadcast_hls_segment(sb.freeze(), 2000, discontinuity);
        }
        Ok(use_keep_alive)
    }

    async fn proxy_stream_response(
        &self,
        stream: &mut TcpStream,
        ctx: &SessionContext,
        is_head: bool,
        close_after: bool,
        range_header: Option<&str>,
    ) -> Result<bool, std::io::Error> {
        let mut active_config = ctx.route_config.read().clone();
        let mut observed_epoch = ctx.route_epoch.load(Ordering::SeqCst);
        let tee = &ctx.tee;
        let failover = &ctx.failover;
        let build_lines = |cfg: &StreamSessionConfig| -> Vec<(String, String)> {
            let mut lines = Vec::with_capacity(1 + cfg.backup_urls.len());
            lines.push(("primary".to_string(), cfg.upstream_url.clone()));
            for (idx, url) in cfg.backup_urls.iter().enumerate() {
                let trimmed = url.trim();
                if !trimmed.is_empty() {
                    lines.push((format!("backup_{idx}"), trimmed.to_string()));
                }
            }
            lines
        };
        let mut all_lines = build_lines(&active_config);

        let stall_timeout = Duration::from_millis(
            active_config
                .stall_timeout_ms
                .unwrap_or(DEFAULT_STALL_TIMEOUT_MS.max(0) as u64)
                .max(50),
        );
        let mut max_attempts = all_lines.len().saturating_add(1);
        let mut attempt_idx = 0usize;
        let mut tried_lines: HashSet<String> = HashSet::new();
        let mut headers_sent = false;
        let mut last_error_status: Option<(u16, String)> = None;
        let mut prev_failed_line: Option<(String, String)> = None;
        let mut flv_parser = if active_config.is_flv {
            Some(FlvParser::new())
        } else {
            None
        };

        while attempt_idx < max_attempts {
            attempt_idx += 1;
            let config = &active_config;
            let now_ms = now_epoch_ms();
            let chosen = {
                let best = failover
                    .lock()
                    .select_best(now_ms)
                    .map(|l| (l.id.clone(), l.url.clone()));
                match best {
                    Some((id, url)) if !tried_lines.contains(&id) => Some((id, url)),
                    _ => all_lines
                        .iter()
                        .find(|(id, _)| !tried_lines.contains(id))
                        .cloned(),
                }
            };

            let Some((line_id, mut target_url)) = chosen else {
                break;
            };
            if let Some((from_line_id, reason)) = prev_failed_line.take() {
                self.emit_event(RelayEvent::Failover {
                    session_id: config.session_id.clone(),
                    from_line_id,
                    to_line_id: line_id.clone(),
                    reason,
                });
            }
            tried_lines.insert(line_id.clone());
            *ctx.active_line_id.lock() = line_id.clone();

            // Proactive URL lease renewal before dialing an expiring CDN token.
            if line_id == "primary" {
                let maybe_exp = *ctx.current_expires_at_ms.lock();
                let lead_ms = config.lease_lead_ms.unwrap_or(DEFAULT_LEASE_LEAD_MS);
                if let (Some(exp), Some(refresher)) = (maybe_exp, ctx.lease_refresher.as_ref()) {
                    if FailoverPool::needs_lease_renewal(now_ms, exp, lead_ms) {
                        if let Some((renewed_url, next_exp)) = refresher(&line_id) {
                            info!("Proactively renewed stream lease for [{}]", line_id);
                            target_url = renewed_url;
                            *ctx.current_expires_at_ms.lock() = next_exp;
                        }
                    }
                }
            }

            let log_url = target_url.split(['?', '#']).next().unwrap_or(&target_url);
            info!(
                "Loopback relay proxying stream [{}] for: {}",
                line_id, log_url
            );

            let req_headers = resolve_session_headers(
                config,
                ctx.header_provider.as_ref(),
                &target_url,
                range_header,
            );
            let req_started = Instant::now();
            let http_client = Arc::clone(&self.client.read());
            let upstream_res = http_client
                .fetch_stream(&target_url, &req_headers, &config.site, config.network_mode)
                .await;

            let upstream_resp = match upstream_res {
                Ok(resp) => resp,
                Err(TlsClientError::SecurityPolicy(msg)) => {
                    warn!("Relay SSRF policy blocked upstream {}: {}", log_url, msg);
                    self.emit_event(RelayEvent::Error {
                        session_id: config.session_id.clone(),
                        message: msg.clone(),
                    });
                    *ctx.last_error.lock() = Some(msg);
                    if !headers_sent {
                        let forbidden = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        stream.write_all(forbidden.as_bytes()).await?;
                        return Ok(false);
                    }
                    break;
                }
                Err(e) => {
                    let msg = e.to_string();
                    error!("Upstream fetch failed on [{}]: {}", line_id, msg);
                    self.emit_event(RelayEvent::Error {
                        session_id: config.session_id.clone(),
                        message: msg.clone(),
                    });
                    *ctx.last_error.lock() = Some(msg.clone());
                    prev_failed_line = Some((line_id.clone(), msg));
                    failover.lock().report_failure(&line_id, now_epoch_ms());
                    continue;
                }
            };

            if !upstream_resp.status().is_success() {
                let status = upstream_resp.status();
                let reason = status.canonical_reason().unwrap_or("Bad Gateway");
                let msg = format!("HTTP {} {reason}", status.as_u16());
                warn!(
                    "Upstream [{}] returned non-success status {} for {}",
                    line_id, status, log_url
                );
                self.emit_event(RelayEvent::Error {
                    session_id: config.session_id.clone(),
                    message: msg.clone(),
                });
                *ctx.last_error.lock() = Some(msg.clone());
                prev_failed_line = Some((line_id.clone(), msg));
                failover.lock().report_failure(&line_id, now_epoch_ms());
                last_error_status = Some((status.as_u16(), reason.to_string()));
                continue;
            }

            let ttfb_ms = req_started.elapsed().as_secs_f64() * 1000.0;
            failover.lock().report_success(&line_id, ttfb_ms);

            let final_url = upstream_resp.url().to_string();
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
                let conn_hdr = if close_after { "close" } else { "keep-alive" };
                let head_headers = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: 0\r\nConnection: {conn_hdr}\r\n\r\n"
                );
                stream.write_all(head_headers.as_bytes()).await?;
                return Ok(!close_after);
            }

            // Rewrite HLS manifests so relative/absolute variant playlists, segments, and keys
            // stay routed through this relay with dynamic headers & keep-alive reuse.
            if !config.is_flv && is_hls_playlist(&content_type, &final_url) {
                let body = read_bounded_playlist(upstream_resp).await?;
                let conn_hdr = if close_after { "close" } else { "keep-alive" };
                let (out_bytes, out_ct): (Bytes, &str) = match std::str::from_utf8(&body) {
                    Ok(text) if text.trim_start().starts_with("#EXTM3U") => (
                        Bytes::from(rewrite_hls_manifest(
                            text,
                            &final_url,
                            &config.session_id,
                            config.auth_token.as_deref(),
                        )),
                        "application/vnd.apple.mpegurl",
                    ),
                    _ => (body, content_type.as_str()),
                };
                ctx.bytes_transferred
                    .fetch_add(out_bytes.len() as u64, Ordering::Relaxed);
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {out_ct}\r\nContent-Length: {}\r\nConnection: {conn_hdr}\r\n\r\n",
                    out_bytes.len()
                );
                stream.write_all(hdr.as_bytes()).await?;
                stream.write_all(&out_bytes).await?;
                return Ok(!close_after);
            }

            if !headers_sent {
                let response_headers = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                    content_type
                );
                stream.write_all(response_headers.as_bytes()).await?;
                headers_sent = true;
            }

            let mut byte_stream = upstream_resp.bytes_stream();
            let mut should_failover = false;
            let mut route_switched = false;
            let mut shutdown = false;
            let mut window_started = Instant::now();
            let mut window_bytes = 0u64;
            let mut slow_windows = 0u32;
            let bitrate_window = Duration::from_millis(
                config
                    .stall_timeout_ms
                    .map(|ms| ms.clamp(80, BITRATE_WINDOW_MS))
                    .unwrap_or(BITRATE_WINDOW_MS),
            );

            loop {
                if ctx.route_epoch.load(Ordering::SeqCst) != observed_epoch {
                    route_switched = true;
                    break;
                }
                let next_res = tokio::select! {
                    _ = self.shutdown_token.cancelled() => {
                        shutdown = true;
                        break;
                    }
                    _ = ctx.route_notify.notified() => {
                        if ctx.route_epoch.load(Ordering::SeqCst) != observed_epoch {
                            route_switched = true;
                            break;
                        }
                        continue;
                    }
                    item = tokio::time::timeout(stall_timeout, byte_stream.next()) => item,
                };

                let Some(chunk_res) = (match next_res {
                    Ok(opt) => opt,
                    Err(_) => {
                        let msg = format!("stall timeout after {stall_timeout:?}");
                        warn!(
                            "Stall watchdog triggered on [{}] after {:?}",
                            line_id, stall_timeout
                        );
                        self.emit_event(RelayEvent::Error {
                            session_id: config.session_id.clone(),
                            message: msg.clone(),
                        });
                        *ctx.last_error.lock() = Some(msg.clone());
                        prev_failed_line = Some((line_id.clone(), msg));
                        failover.lock().report_failure(&line_id, now_epoch_ms());
                        should_failover = !config.backup_urls.is_empty();
                        break;
                    }
                }) else {
                    break;
                };

                match chunk_res {
                    Ok(chunk) => {
                        if chunk.is_empty() {
                            continue;
                        }

                        // If FLV, parse ONCE with bounded buffer, cache header/metadata/seq header
                        // for preparsed recording, split broadcast chunks cleanly at IDR keyframe
                        // boundaries, and emit normalized monotonic bytes.
                        let out_bytes = if let Some(ref mut parser) = flv_parser {
                            if let Err(msg) = parser.push_checked(&chunk) {
                                *ctx.last_error.lock() = Some(msg.to_string());
                                should_failover = !config.backup_urls.is_empty();
                                break;
                            }
                            let mut fixed_buf = bytes::BytesMut::new();
                            let mut seg_buf = bytes::BytesMut::new();
                            let mut seg_starts_kf = false;
                            let mut seg_has_video = false;
                            if let Some(hdr) = parser.parse_header() {
                                *ctx.cached_header.lock() = Some(hdr.clone());
                                fixed_buf.extend_from_slice(&hdr);
                                seg_buf.extend_from_slice(&hdr);
                            }
                            while let Some(tag) = parser.next_tag() {
                                let is_video = tag.header.tag_type == TAG_TYPE_VIDEO;
                                let is_seq = is_video && tag.is_sequence_header();
                                let is_kf = is_video && !is_seq && tag.is_keyframe();
                                let serialized = FlvParser::serialize_tag(&tag);
                                if tag.header.tag_type == TAG_TYPE_SCRIPT {
                                    *ctx.cached_metadata.lock() = Some(serialized.clone());
                                } else if is_seq {
                                    *ctx.cached_video_seq.lock() = Some(serialized.clone());
                                }
                                if is_kf && !seg_buf.is_empty() {
                                    tee.broadcast_flv_chunk(
                                        seg_buf.split().freeze(),
                                        seg_starts_kf,
                                        seg_has_video,
                                    );
                                    seg_starts_kf = true;
                                    seg_has_video = false;
                                } else if seg_buf.is_empty() && is_kf {
                                    seg_starts_kf = true;
                                }
                                if is_video && !is_seq {
                                    seg_has_video = true;
                                }
                                fixed_buf.extend_from_slice(&serialized);
                                seg_buf.extend_from_slice(&serialized);
                            }
                            if !seg_buf.is_empty() {
                                tee.broadcast_flv_chunk(
                                    seg_buf.freeze(),
                                    seg_starts_kf,
                                    seg_has_video,
                                );
                            }
                            if fixed_buf.is_empty() {
                                continue;
                            }
                            fixed_buf.freeze()
                        } else {
                            tee.broadcast(chunk.clone());
                            chunk
                        };

                        if out_bytes.is_empty() {
                            continue;
                        }

                        ctx.bytes_transferred
                            .fetch_add(out_bytes.len() as u64, Ordering::Relaxed);

                        if write_chunk(stream, &out_bytes).await.is_err() {
                            return Ok(false); // Local client disconnected
                        }

                        // Sustained slow-drip throughput check (catches throttled CDNs that
                        // never trip the zero-byte stall watchdog).
                        if let Some(min_bps) = config.min_bitrate_bps.filter(|&v| v > 0) {
                            window_bytes = window_bytes.saturating_add(out_bytes.len() as u64);
                            let elapsed = window_started.elapsed();
                            if elapsed >= bitrate_window {
                                let actual_bps = ((window_bytes as f64) * 8.0)
                                    / elapsed.as_secs_f64().max(0.001);
                                window_started = Instant::now();
                                window_bytes = 0;
                                if actual_bps < (min_bps as f64) {
                                    slow_windows = slow_windows.saturating_add(1);
                                    if slow_windows >= SLOW_WINDOWS_BEFORE_FAILOVER
                                        && !config.backup_urls.is_empty()
                                    {
                                        let msg = format!(
                                            "low bitrate {:.0} bps < {min_bps} bps",
                                            actual_bps
                                        );
                                        warn!(
                                            "Sustained low bitrate on [{}]: {:.0} bps < {} bps",
                                            line_id, actual_bps, min_bps
                                        );
                                        self.emit_event(RelayEvent::Error {
                                            session_id: config.session_id.clone(),
                                            message: msg.clone(),
                                        });
                                        *ctx.last_error.lock() = Some(msg.clone());
                                        prev_failed_line = Some((line_id.clone(), msg));
                                        failover.lock().report_failure(&line_id, now_epoch_ms());
                                        should_failover = true;
                                        break;
                                    }
                                } else {
                                    slow_windows = 0;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        warn!("Stream chunk error on [{}]: {}", line_id, msg);
                        self.emit_event(RelayEvent::Error {
                            session_id: config.session_id.clone(),
                            message: msg.clone(),
                        });
                        *ctx.last_error.lock() = Some(msg.clone());
                        prev_failed_line = Some((line_id.clone(), msg));
                        failover.lock().report_failure(&line_id, now_epoch_ms());
                        should_failover = !config.backup_urls.is_empty();
                        break;
                    }
                }
            }

            if shutdown {
                break;
            }
            if route_switched {
                observed_epoch = ctx.route_epoch.load(Ordering::SeqCst);
                active_config = ctx.route_config.read().clone();
                all_lines = build_lines(&active_config);
                max_attempts = all_lines.len().saturating_add(1);
                attempt_idx = 0;
                tried_lines.clear();
                prev_failed_line = None;
                if let Some(ref mut parser) = flv_parser {
                    parser.reset_for_failover();
                }
                continue;
            }
            if !should_failover {
                break;
            }
            ctx.failover_count.fetch_add(1, Ordering::Relaxed);
            if let Some(ref mut parser) = flv_parser {
                parser.reset_for_failover();
            }
        }

        if !headers_sent {
            let (code, reason) = last_error_status.unwrap_or((502, "Bad Gateway".to_string()));
            let err_resp = format!(
                "HTTP/1.1 {code} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(err_resp.as_bytes()).await?;
            return Ok(false);
        }

        let _ = stream.write_all(b"0\r\n\r\n").await;
        Ok(false)
    }
}

fn authorize_request(config: &StreamSessionConfig, raw_path: &str, header_lines: &[&str]) -> bool {
    if let Some(expected_token) = config.auth_token.as_deref().filter(|t| !t.is_empty()) {
        let provided = extract_request_token(raw_path, header_lines);
        return provided
            .map(|tok| constant_time_eq(tok.as_bytes(), expected_token.as_bytes()))
            .unwrap_or(false);
    }
    true
}

async fn read_bounded_playlist(resp: reqwest::Response) -> Result<Bytes, std::io::Error> {
    let mut byte_stream = resp.bytes_stream();
    let mut buf = bytes::BytesMut::new();
    while let Some(chunk_res) = byte_stream.next().await {
        let chunk = chunk_res.map_err(std::io::Error::other)?;
        if buf.len().saturating_add(chunk.len()) > MAX_PLAYLIST_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "HLS playlist exceeded size limit",
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf.freeze())
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_net::ssrf::OutboundPolicy;

    fn test_proxy_config() -> ProxyConfig {
        ProxyConfig {
            outbound_policy: OutboundPolicy::AllowLoopback,
            ..ProxyConfig::default()
        }
    }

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
            LoopbackRelayEngine::start(test_proxy_config(), tokio::runtime::Handle::current())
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
            backup_urls: vec![],
            stall_timeout_ms: None,
            min_bitrate_bps: None,
            expires_at_ms: None,
            lease_lead_ms: None,
        });
        engine.register_session(StreamSessionConfig {
            session_id: "deny".to_string(),
            upstream_url: format!("http://127.0.0.1:{}/forbidden", up_port),
            site: "test".to_string(),
            network_mode: NetworkMode::Direct,
            headers: HashMap::new(),
            is_flv: true,
            auth_token: None,
            backup_urls: vec![],
            stall_timeout_ms: None,
            min_bitrate_bps: None,
            expires_at_ms: None,
            lease_lead_ms: None,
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
            LoopbackRelayEngine::start(test_proxy_config(), tokio::runtime::Handle::current())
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
            backup_urls: vec![],
            stall_timeout_ms: None,
            min_bitrate_bps: None,
            expires_at_ms: None,
            lease_lead_ms: None,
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
            LoopbackRelayEngine::start(test_proxy_config(), tokio::runtime::Handle::current())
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
            backup_urls: vec![],
            stall_timeout_ms: None,
            min_bitrate_bps: None,
            expires_at_ms: None,
            lease_lead_ms: None,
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

    #[tokio::test]
    async fn test_relay_strict_ssrf_blocks_loopback_upstream() {
        let engine =
            LoopbackRelayEngine::start(ProxyConfig::default(), tokio::runtime::Handle::current())
                .await
                .unwrap();

        engine.register_session(StreamSessionConfig {
            session_id: "ssrf_block".to_string(),
            upstream_url: "http://127.0.0.1:9999/secret".to_string(),
            site: "test".to_string(),
            network_mode: NetworkMode::Direct,
            headers: HashMap::new(),
            is_flv: false,
            auth_token: None,
            backup_urls: vec![],
            stall_timeout_ms: None,
            min_bitrate_bps: None,
            expires_at_ms: None,
            lease_lead_ms: None,
        });

        let (hdrs, body) = read_http_response(engine.port(), "/stream/ssrf_block").await;
        assert!(
            hdrs.starts_with("HTTP/1.1 403 Forbidden"),
            "expected 403 Forbidden under StrictSsrf, got: {hdrs}"
        );
        assert!(body.is_empty());
        engine.shutdown();
    }

    #[tokio::test]
    async fn test_relay_failover_switches_to_backup_on_primary_502() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = upstream.accept().await.unwrap();
                let mut buf = [0u8; 512];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("GET /primary ") {
                    sock.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await
                        .unwrap();
                } else {
                    sock.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nConnection: close\r\n\r\n#EXTM3U\n#BACKUP\n",
                    )
                    .await
                    .unwrap();
                }
            }
        });

        let engine =
            LoopbackRelayEngine::start(test_proxy_config(), tokio::runtime::Handle::current())
                .await
                .unwrap();

        engine.register_session(StreamSessionConfig {
            session_id: "failover_502".to_string(),
            upstream_url: format!("http://127.0.0.1:{up_port}/primary"),
            site: "test".to_string(),
            network_mode: NetworkMode::Direct,
            headers: HashMap::new(),
            is_flv: false,
            auth_token: None,
            backup_urls: vec![format!("http://127.0.0.1:{up_port}/backup")],
            stall_timeout_ms: Some(500),
            min_bitrate_bps: None,
            expires_at_ms: None,
            lease_lead_ms: None,
        });

        let (hdrs, body) = read_http_response(engine.port(), "/stream/failover_502").await;
        assert!(hdrs.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(body, b"#EXTM3U\n#BACKUP\n");

        engine.shutdown();
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn test_relay_stall_watchdog_switches_flv_without_duplicate_header() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream.local_addr().unwrap().port();
        let flv_hdr = b"FLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00".to_vec();
        let make_tag = |ts: u32, payload: u8| -> Vec<u8> {
            vec![
                0x09,
                0x00,
                0x00,
                0x02,
                ((ts >> 16) & 0xFF) as u8,
                ((ts >> 8) & 0xFF) as u8,
                (ts & 0xFF) as u8,
                ((ts >> 24) & 0xFF) as u8,
                0x00,
                0x00,
                0x00,
                0x17,
                payload,
                0x00,
                0x00,
                0x00,
                0x0D,
            ]
        };
        let tag1 = make_tag(100, 0x01);
        let tag2 = make_tag(0, 0x02);
        let hdr_clone = flv_hdr.clone();

        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = upstream.accept().await.unwrap();
                let mut buf = [0u8; 512];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("GET /primary.flv ") {
                    sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: video/x-flv\r\nConnection: close\r\n\r\n")
                        .await
                        .unwrap();
                    sock.write_all(&hdr_clone).await.unwrap();
                    sock.write_all(&tag1).await.unwrap();
                    sock.flush().await.unwrap();
                    // Hold socket open without sending more bytes to trip stall watchdog.
                    tokio::time::sleep(Duration::from_millis(450)).await;
                } else {
                    sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: video/x-flv\r\nConnection: close\r\n\r\n")
                        .await
                        .unwrap();
                    sock.write_all(&hdr_clone).await.unwrap();
                    sock.write_all(&tag2).await.unwrap();
                    sock.flush().await.unwrap();
                }
            }
        });

        let engine =
            LoopbackRelayEngine::start(test_proxy_config(), tokio::runtime::Handle::current())
                .await
                .unwrap();

        engine.register_session(StreamSessionConfig {
            session_id: "stall_flv".to_string(),
            upstream_url: format!("http://127.0.0.1:{up_port}/primary.flv"),
            site: "test".to_string(),
            network_mode: NetworkMode::Direct,
            headers: HashMap::new(),
            is_flv: true,
            auth_token: None,
            backup_urls: vec![format!("http://127.0.0.1:{up_port}/backup.flv")],
            stall_timeout_ms: Some(150),
            min_bitrate_bps: None,
            expires_at_ms: None,
            lease_lead_ms: None,
        });

        let (hdrs, body) = read_http_response(engine.port(), "/stream/stall_flv").await;
        assert!(hdrs.starts_with("HTTP/1.1 200 OK"));
        // Verify exactly 1 FLV header + 2 tags = 13 + 17 + 17 = 47 bytes
        assert_eq!(body.len(), 13 + 17 + 17);
        assert_eq!(&body[0..13], flv_hdr.as_slice());
        // Tag 1 rebased from 100 -> 0, Tag 2 re-anchored from backup ts=0 -> 1 (strictly monotonic)
        let ts1 = ((body[17] as u32) << 16) | ((body[18] as u32) << 8) | (body[19] as u32);
        let ts2 = ((body[34] as u32) << 16) | ((body[35] as u32) << 8) | (body[36] as u32);
        assert_eq!(ts1, 0);
        assert!(
            ts2 > ts1,
            "backup tag timestamp must stay monotonic: {ts1} -> {ts2}"
        );
        assert_eq!(body[25], 0x01);
        assert_eq!(body[42], 0x02);

        engine.shutdown();
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn test_relay_hls_manifest_rewrite_dynamic_cookies_and_keepalive() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream.local_addr().unwrap().port();
        let seen_cookies = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let seen_clone = Arc::clone(&seen_cookies);
        let srv = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut sock, _) = upstream.accept().await.unwrap();
                let mut buf = [0u8; 2048];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
                let ck = req
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        if k.trim().eq_ignore_ascii_case("cookie") {
                            Some(v.trim().to_string())
                        } else {
                            None
                        }
                    })
                    .unwrap_or_default();
                seen_clone.lock().push((path.clone(), ck));

                let (ct, body): (&str, &[u8]) = if path.contains("/master.m3u8") {
                    (
                        "application/vnd.apple.mpegurl",
                        b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000\n../variants/high.m3u8\n",
                    )
                } else if path.contains("/variants/high.m3u8") {
                    (
                        "application/vnd.apple.mpegurl",
                        b"#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"/keys/k1.key\"\n/segments/seg1.ts\n",
                    )
                } else {
                    ("video/mp2t", b"SEGDATA123")
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
                sock.write_all(body).await.unwrap();
            }
        });

        let engine =
            LoopbackRelayEngine::start(test_proxy_config(), tokio::runtime::Handle::current())
                .await
                .unwrap();

        let provider: HeaderProvider = Arc::new(|url: &str| {
            let mut h = HashMap::new();
            if url.contains("/segments/") {
                h.insert("cookie".to_string(), "seg_ck=segval".to_string());
            } else {
                h.insert("cookie".to_string(), "pl_ck=plval".to_string());
            }
            h
        });
        let local_url = engine.register_session_with_provider(
            StreamSessionConfig {
                session_id: "hls_sess".to_string(),
                upstream_url: format!("http://127.0.0.1:{up_port}/playlists/master.m3u8"),
                site: "niconico".to_string(),
                network_mode: NetworkMode::Direct,
                headers: HashMap::new(),
                is_flv: false,
                auth_token: Some("tok-hls".to_string()),
                backup_urls: vec![],
                stall_timeout_ms: None,
                min_bitrate_bps: None,
                expires_at_ms: None,
                lease_lead_ms: None,
            },
            Some(provider),
        );
        assert!(local_url.contains("/stream/hls_sess?token=tok-hls"));

        // 1. Fetch master playlist with keep-alive, follow rewritten variant, then segment
        let (h1, b1) = read_http_response(engine.port(), "/stream/hls_sess?token=tok-hls").await;
        assert!(h1.starts_with("HTTP/1.1 200 OK"));
        let master_text = String::from_utf8(b1).unwrap();
        let variant_path = master_text
            .lines()
            .find(|l| l.starts_with("/hls/hls_sess/"))
            .unwrap()
            .to_string();
        assert!(variant_path.contains(".m3u8?token=tok-hls"));

        let (h2, b2) = read_http_response(engine.port(), &variant_path).await;
        assert!(h2.starts_with("HTTP/1.1 200 OK"));
        let variant_text = String::from_utf8(b2).unwrap();
        assert!(variant_text.contains("URI=\"/hls/hls_sess/"));
        let seg_path = variant_text
            .lines()
            .find(|l| l.starts_with("/hls/hls_sess/"))
            .unwrap()
            .to_string();
        assert!(seg_path.contains(".ts?token=tok-hls"));

        let (h3, b3) = read_http_response(engine.port(), &seg_path).await;
        assert!(h3.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(b3, b"SEGDATA123");

        // Verify path-scoped cookies reached upstream cleanly
        let cookies = seen_cookies.lock().clone();
        assert_eq!(cookies.len(), 3);
        assert_eq!(cookies[0].1, "pl_ck=plval");
        assert_eq!(cookies[1].1, "pl_ck=plval");
        assert_eq!(cookies[2].1, "seg_ck=segval");

        let stats = engine.session_stats("hls_sess").unwrap();
        assert!(stats.bytes_transferred >= 10);

        // Invalid base64 subresource rejected with 400
        let (h_bad, _) =
            read_http_response(engine.port(), "/hls/hls_sess/!!!bad!!!?token=tok-hls").await;
        assert!(h_bad.starts_with("HTTP/1.1 400"));

        engine.shutdown();
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn test_relay_proactive_lease_renewal_and_slow_bitrate_failover() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream.local_addr().unwrap().port();
        let hit_renewed = Arc::new(AtomicU32::new(0));
        let hit_renewed_srv = Arc::clone(&hit_renewed);
        let srv = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut sock, _) = upstream.accept().await.unwrap();
                let mut buf = [0u8; 512];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("GET /renewed.m3u8 ") {
                    hit_renewed_srv.fetch_add(1, Ordering::Relaxed);
                    sock.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: 8\r\nConnection: close\r\n\r\n#EXTM3U\n",
                    )
                    .await
                    .unwrap();
                } else if req.starts_with("GET /slow.bin ") {
                    sock.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n",
                    )
                    .await
                    .unwrap();
                    for _ in 0..6 {
                        let _ = sock.write_all(b"x").await;
                        let _ = sock.flush().await;
                        tokio::time::sleep(Duration::from_millis(55)).await;
                    }
                } else {
                    sock.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: 6\r\nConnection: close\r\n\r\nFASTOK",
                    )
                    .await
                    .unwrap();
                }
            }
        });

        let engine =
            LoopbackRelayEngine::start(test_proxy_config(), tokio::runtime::Handle::current())
                .await
                .unwrap();

        let renewed_url = format!("http://127.0.0.1:{up_port}/renewed.m3u8");
        let refresher: LeaseRefresher =
            Arc::new(move |_line| Some((renewed_url.clone(), Some(now_epoch_ms() + 600_000))));
        engine.register_session_with_hooks(
            StreamSessionConfig {
                session_id: "renew".to_string(),
                upstream_url: format!("http://127.0.0.1:{up_port}/expired.m3u8"),
                site: "test".to_string(),
                network_mode: NetworkMode::Direct,
                headers: HashMap::new(),
                is_flv: false,
                auth_token: None,
                backup_urls: vec![],
                stall_timeout_ms: None,
                min_bitrate_bps: None,
                expires_at_ms: Some(now_epoch_ms() + 1_000),
                lease_lead_ms: Some(30_000),
            },
            None,
            Some(refresher),
        );
        let (hr, br) = read_http_response(engine.port(), "/stream/renew").await;
        assert!(hr.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(br, b"#EXTM3U\n");
        assert_eq!(hit_renewed.load(Ordering::Relaxed), 1);

        engine.register_session(StreamSessionConfig {
            session_id: "slow".to_string(),
            upstream_url: format!("http://127.0.0.1:{up_port}/slow.bin"),
            site: "test".to_string(),
            network_mode: NetworkMode::Direct,
            headers: HashMap::new(),
            is_flv: false,
            auth_token: None,
            backup_urls: vec![format!("http://127.0.0.1:{up_port}/fast.bin")],
            stall_timeout_ms: Some(80),
            min_bitrate_bps: Some(100_000),
            expires_at_ms: None,
            lease_lead_ms: None,
        });
        let (hs, bs) = read_http_response(engine.port(), "/stream/slow").await;
        assert!(hs.starts_with("HTTP/1.1 200 OK"));
        assert!(bs.ends_with(b"FASTOK"));
        assert_eq!(engine.session_stats("slow").unwrap().failover_count, 1);

        engine.shutdown();
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn test_switch_upstream_route_hot_swaps_live_route_and_surfaces_record_io_error() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = upstream.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = upstream.accept().await.unwrap();
                let mut buf = [0u8; 512];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("GET /line_b.m3u8 ") {
                    sock.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: 15\r\nConnection: close\r\n\r\n#EXTM3U\n#LINEB\n",
                    )
                    .await
                    .unwrap();
                } else {
                    sock.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: 15\r\nConnection: close\r\n\r\n#EXTM3U\n#LINEA\n",
                    )
                    .await
                    .unwrap();
                }
            }
        });

        let events = Arc::new(parking_lot::Mutex::new(Vec::<RelayEvent>::new()));
        let events_cb = Arc::clone(&events);
        let engine =
            LoopbackRelayEngine::start(test_proxy_config(), tokio::runtime::Handle::current())
                .await
                .unwrap();
        engine.set_event_hook(Some(Arc::new(move |ev| {
            events_cb.lock().push(ev);
        })));

        engine.register_session(StreamSessionConfig {
            session_id: "hotswap".to_string(),
            upstream_url: format!("http://127.0.0.1:{up_port}/line_a.m3u8"),
            site: "test".to_string(),
            network_mode: NetworkMode::Direct,
            headers: HashMap::new(),
            is_flv: false,
            auth_token: None,
            backup_urls: vec![],
            stall_timeout_ms: None,
            min_bitrate_bps: None,
            expires_at_ms: None,
            lease_lead_ms: None,
        });

        let (h1, b1) = read_http_response(engine.port(), "/stream/hotswap").await;
        assert!(h1.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(b1, b"#EXTM3U\n#LINEA\n");
        assert_eq!(
            engine.session_stats("hotswap").unwrap().active_line_id,
            "primary"
        );

        // Hot-switch route without dropping session!
        assert!(engine.switch_upstream_route(
            "hotswap",
            format!("http://127.0.0.1:{up_port}/line_b.m3u8"),
            vec![],
            HashMap::new(),
            None,
        ));
        let (h2, b2) = read_http_response(engine.port(), "/stream/hotswap").await;
        assert!(h2.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(b2, b"#EXTM3U\n#LINEB\n");
        assert!(events.lock().iter().any(|ev| matches!(
            ev,
            RelayEvent::Failover { session_id, reason, .. }
                if session_id == "hotswap" && reason == "route_hot_switch"
        )));

        // Trigger disk blocker recording error and verify RelaySessionStats.recording_error surfaces it
        let tmp_dir =
            std::env::temp_dir().join(format!("prism_relay_rec_err_{}", std::process::id()));
        let blocker = tmp_dir.join("blocker_file");
        std::fs::create_dir_all(&tmp_dir).unwrap();
        std::fs::write(&blocker, b"x").unwrap();

        assert!(engine.start_record("hotswap", blocker, "rec_fail".to_string(), 60, 0));
        tokio::time::sleep(Duration::from_millis(60)).await;
        let st = engine.session_stats("hotswap").unwrap();
        assert!(!st.recording_active);
        assert!(st.recording_error.as_deref().is_some_and(|s| !s.is_empty()));
        assert!(events.lock().iter().any(|ev| matches!(
            ev,
            RelayEvent::RecordingChanged { session_id, active: false, .. } if session_id == "hotswap"
        )));

        let _ = std::fs::remove_dir_all(&tmp_dir);
        engine.shutdown();
        srv.await.unwrap();
    }
}
