//! Thin FFI boundary for `flutter_rust_bridge` v2.
//! Owns the global Tokio runtime, mobile pause/resume cancellation lifecycle,
//! loopback relay + zero-copy recording, multi-CDN failover pools, frame-batched
//! danmaku sessions, and stateless bridge entrypoints for Flutter UI shells.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::{Mutex, RwLock};
use prism_core::sites::fc2live::Fc2ControlHandle;
use prism_core::sites::niconico::NiconicoSeatHandle;
use prism_core::{
    auth_login_spec as core_auth_login_spec, cookie_domains_for_platform, DomainClassifier,
    LiveCoreClient, ResolvedTarget, SiteRegistry,
};
use prism_core_types::{
    AccountSessionMeta, AppError, AppEvent, AspectProfile, AuthChallenge, AuthLoginSpec,
    ContentFilterPolicy, CredentialStatus, CursorPage, DanmakuEvent, FollowRef, LiveRoomPage,
    LiveStatusSnapshot, MutationAck, PageCursor, PlayResolution, PrismError, PrismResult,
    ProgressEvent, RoomSnapshot, ScenePreset, SpaceCollection,
};
use prism_danmaku::{decode_raw_packet, DanmakuPipeline, LiveDanmakuHandle, PipelineStats};
use prism_iptv::{
    filter_channels, parse_m3u_playlist, parse_xmltv, EpgProgramme, IptvChannel, ParsedM3uPlaylist,
};
use prism_net::ssrf::OutboundPolicy;
use prism_net::tls_client::{Method, NetworkMode, ProxyConfig, ProxyRoutingMode, StealthTlsClient};
use prism_plugin::{
    verify_plugin_bundle, JsPluginLimits, JsPluginRuntime, PluginManifest, PluginVerifyOptions,
    VerifiedPlugin,
};
use prism_record::failover::{CdnLine, FailoverPool};
use prism_record::relay::{
    HeaderProvider, LoopbackRelayEngine, RelayEvent, RelaySessionStats, StreamSessionConfig,
};
use prism_store::{
    import_v5_follows_json as store_import_v5, import_v5_follows_json_with_progress,
    BackupImportSummary, FollowRecord, FollowSummary, ImportReport, IptvSubscriptionRecord,
    LruFollowSummaryCache, PluginRecord, PrismStore, SessionManager, WatchHistoryEntry,
    DEFAULT_PROFILE,
};
use tokio::runtime::Runtime;
use tokio::sync::{broadcast, Semaphore};
use tokio_util::sync::CancellationToken;

pub mod c_abi;
pub mod rpc;

const EVENT_CHANNEL_CAPACITY: usize = 256;
const EVENT_RING_CAPACITY: usize = 512;
const CRITICAL_EVENT_RING_CAPACITY: usize = 256;
const FOLLOW_CACHE_MAX_ENTRIES: usize = 64;
const FOLLOW_CACHE_TTL_SECS: u64 = 30;

/// Event envelope stored in the bounded ring buffer for poll-based FFI consumers.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SequencedAppEvent {
    pub seq: u64,
    pub event: AppEvent,
}

/// Result returned by [`poll_events`].
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EventPollBatch {
    pub events: Vec<SequencedAppEvent>,
    pub next_seq: u64,
    pub dropped: u64,
}

fn is_critical_event(event: &AppEvent) -> bool {
    match event {
        AppEvent::RecordingStateChanged { .. }
        | AppEvent::RelayFailover { .. }
        | AppEvent::RelayError { .. }
        | AppEvent::KeepAliveDropped { .. }
        | AppEvent::AuthExpired { .. } => true,
        AppEvent::TaskProgress(p) => p.done,
        AppEvent::LiveStatusDelta { .. } => false,
    }
}

struct EventRing {
    next_seq: u64,
    critical_items: VecDeque<SequencedAppEvent>,
    telemetry_items: VecDeque<SequencedAppEvent>,
}

impl EventRing {
    fn new() -> Self {
        Self {
            next_seq: 1,
            critical_items: VecDeque::with_capacity(CRITICAL_EVENT_RING_CAPACITY),
            telemetry_items: VecDeque::with_capacity(EVENT_RING_CAPACITY),
        }
    }

    fn push(&mut self, event: AppEvent) {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        if is_critical_event(&event) {
            if self.critical_items.len() >= CRITICAL_EVENT_RING_CAPACITY {
                self.critical_items.pop_front();
            }
            self.critical_items
                .push_back(SequencedAppEvent { seq, event });
        } else {
            if self.telemetry_items.len() >= EVENT_RING_CAPACITY {
                self.telemetry_items.pop_front();
            }
            self.telemetry_items
                .push_back(SequencedAppEvent { seq, event });
        }
    }

    fn poll(&self, since_seq: u64, max_events: usize) -> EventPollBatch {
        let limit = max_events.clamp(1, EVENT_RING_CAPACITY + CRITICAL_EVENT_RING_CAPACITY);
        let mut merged: Vec<SequencedAppEvent> = self
            .critical_items
            .iter()
            .chain(self.telemetry_items.iter())
            .filter(|e| e.seq > since_seq)
            .cloned()
            .collect();
        merged.sort_by_key(|e| e.seq);

        let total_expected = self.next_seq.saturating_sub(1).saturating_sub(since_seq);
        let dropped = if since_seq > 0 {
            total_expected.saturating_sub(merged.len() as u64)
        } else {
            0
        };

        if merged.len() > limit {
            let mut selected: Vec<SequencedAppEvent> = merged
                .iter()
                .filter(|e| is_critical_event(&e.event))
                .take(limit)
                .cloned()
                .collect();
            for item in &merged {
                if selected.len() >= limit {
                    break;
                }
                if !is_critical_event(&item.event) {
                    selected.push(item.clone());
                }
            }
            selected.sort_by_key(|e| e.seq);
            merged = selected;
        }

        let next_seq = merged.last().map_or(since_seq, |e| e.seq);
        EventPollBatch {
            events: merged,
            next_seq,
            dropped,
        }
    }
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Complete relay registration request exposing failover, low-bitrate watchdog,
/// network proxy mode, and lease-renewal parameters to UI/IPC shells.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RelayRegisterRequest {
    pub session_id: String,
    pub lease_handle_id: Option<u64>,
    pub upstream_url: String,
    #[serde(default)]
    pub backup_urls: Vec<String>,
    pub site: String,
    #[serde(default)]
    pub network_mode: NetworkMode,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    pub is_flv: bool,
    #[serde(default)]
    pub auth_token: Option<String>,
    #[serde(default)]
    pub stall_timeout_ms: Option<u64>,
    #[serde(default)]
    pub min_bitrate_bps: Option<u64>,
    #[serde(default)]
    pub expires_at_ms: Option<i64>,
    #[serde(default)]
    pub lease_lead_ms: Option<i64>,
}

/// Response returned by SSRF-guarded remote M3U/M3U8 playlist fetch.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IptvFetchResult {
    pub not_modified: bool,
    pub etag: Option<String>,
    pub channels: Vec<IptvChannel>,
    #[serde(default)]
    pub epg_urls: Vec<String>,
}

/// Now/Next XMLTV programme pair for a single channel ID.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EpgNowNextEntry {
    pub channel_id: String,
    pub now: Option<EpgProgramme>,
    pub next: Option<EpgProgramme>,
}

enum KeepAliveSession {
    Niconico(NiconicoSeatHandle),
    Fc2(Fc2ControlHandle),
}

impl KeepAliveSession {
    fn is_alive(&self) -> bool {
        match self {
            Self::Niconico(h) => h.is_alive(),
            Self::Fc2(h) => h.is_alive(),
        }
    }

    fn last_error(&self) -> Option<String> {
        match self {
            Self::Niconico(h) => h.last_error(),
            Self::Fc2(h) => h.last_error(),
        }
    }

    fn stop(&mut self) {
        match self {
            Self::Niconico(h) => h.stop(),
            Self::Fc2(h) => h.stop(),
        }
    }
}

/// Play resolution paired with an optional persistent keep-alive handle ID
/// (required for `niconico` seat WS and `fc2live` control WS).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StreamSessionLease {
    pub handle_id: Option<u64>,
    pub resolution: PlayResolution,
    pub message_server_uri: Option<String>,
    pub keepalive_active: bool,
}

struct RequestGuard {
    request_id: String,
    seq: u64,
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        if let Ok(lc) = lifecycle() {
            let mut map = lc.in_flight.lock();
            if map
                .get(&self.request_id)
                .is_some_and(|(s, _)| *s == self.seq)
            {
                map.remove(&self.request_id);
            }
        }
    }
}

#[derive(Default)]
struct LeaseChildResources {
    relay_ids: Vec<String>,
    danmaku_ids: Vec<u64>,
}

struct CoreLifecycle {
    runtime: Runtime,
    foreground_token: Mutex<CancellationToken>,
    current_proxy: RwLock<Option<String>>,
    current_routing_mode: RwLock<ProxyRoutingMode>,
    core_client: RwLock<Arc<LiveCoreClient>>,
    iptv_client: RwLock<Arc<StealthTlsClient>>,
    session_manager: Mutex<Option<Arc<SessionManager>>>,
    store_pool: Mutex<HashMap<String, Arc<PrismStore>>>,
    plugin_runtime: Mutex<Option<Arc<JsPluginRuntime>>>,
    loaded_plugins: RwLock<HashMap<String, VerifiedPlugin>>,
    in_flight: Mutex<HashMap<String, (u64, CancellationToken)>>,
    next_request_seq: AtomicU64,
    event_tx: broadcast::Sender<AppEvent>,
    event_ring: Mutex<EventRing>,
    relay: Mutex<Option<Arc<LoopbackRelayEngine>>>,
    danmaku_sessions: Mutex<HashMap<u64, DanmakuPipeline>>,
    live_danmaku_sessions: Mutex<HashMap<u64, LiveDanmakuHandle>>,
    keepalive_sessions: Mutex<HashMap<u64, KeepAliveSession>>,
    lease_bindings: Mutex<HashMap<u64, LeaseChildResources>>,
    failover_pools: Mutex<HashMap<u64, FailoverPool>>,
    next_session_id: AtomicU64,
}

static LIFECYCLE: OnceLock<Result<CoreLifecycle, String>> = OnceLock::new();

fn lifecycle() -> PrismResult<&'static CoreLifecycle> {
    let res = LIFECYCLE.get_or_init(|| {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .thread_name("prism-core-tokio")
            .build()
            .map_err(|e| e.to_string())?;
        let core_client =
            Arc::new(LiveCoreClient::new(ProxyConfig::default()).map_err(|e| e.to_string())?);
        let iptv_client = Arc::new(
            StealthTlsClient::new(ProxyConfig {
                outbound_policy: OutboundPolicy::StrictSsrf,
                ..ProxyConfig::default()
            })
            .map_err(|e| e.to_string())?,
        );
        let (event_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Ok(CoreLifecycle {
            runtime,
            foreground_token: Mutex::new(CancellationToken::new()),
            current_proxy: RwLock::new(None),
            current_routing_mode: RwLock::new(ProxyRoutingMode::SmartSplit),
            core_client: RwLock::new(core_client),
            iptv_client: RwLock::new(iptv_client),
            session_manager: Mutex::new(None),
            store_pool: Mutex::new(HashMap::new()),
            plugin_runtime: Mutex::new(None),
            loaded_plugins: RwLock::new(HashMap::new()),
            in_flight: Mutex::new(HashMap::new()),
            next_request_seq: AtomicU64::new(1),
            event_tx,
            event_ring: Mutex::new(EventRing::new()),
            relay: Mutex::new(None),
            danmaku_sessions: Mutex::new(HashMap::new()),
            live_danmaku_sessions: Mutex::new(HashMap::new()),
            keepalive_sessions: Mutex::new(HashMap::new()),
            lease_bindings: Mutex::new(HashMap::new()),
            failover_pools: Mutex::new(HashMap::new()),
            next_session_id: AtomicU64::new(1),
        })
    });
    res.as_ref()
        .map_err(|e| PrismError::InvalidArgument(format!("runtime init failed: {e}")))
}

fn current_core_client(lc: &CoreLifecycle) -> Arc<LiveCoreClient> {
    Arc::clone(&lc.core_client.read())
}

fn current_iptv_client(lc: &CoreLifecycle) -> Arc<StealthTlsClient> {
    Arc::clone(&lc.iptv_client.read())
}

fn current_proxy_config(lc: &CoreLifecycle) -> ProxyConfig {
    ProxyConfig {
        default_proxy: lc.current_proxy.read().clone(),
        routing_mode: *lc.current_routing_mode.read(),
        outbound_policy: OutboundPolicy::StrictSsrf,
        ..ProxyConfig::default()
    }
}

fn emit_event(lc: &CoreLifecycle, event: AppEvent) {
    lc.event_ring.lock().push(event.clone());
    let _ = lc.event_tx.send(event);
}

/// Polls buffered backend-to-UI events newer than `since_seq`.
pub fn poll_events(since_seq: u64, max_events: usize) -> PrismResult<EventPollBatch> {
    Ok(lifecycle()?.event_ring.lock().poll(since_seq, max_events))
}

fn register_request(
    lc: &CoreLifecycle,
    request_id: Option<&str>,
) -> (CancellationToken, Option<RequestGuard>) {
    let parent = lc.foreground_token.lock().clone();
    let token = parent.child_token();
    let Some(raw) = request_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return (token, None);
    };
    let seq = lc.next_request_seq.fetch_add(1, Ordering::Relaxed);
    let mut map = lc.in_flight.lock();
    if let Some((_, prev)) = map.insert(raw.to_string(), (seq, token.clone())) {
        // Superseding an older request with the same ID cancels the stale flight automatically.
        prev.cancel();
    }
    (
        token,
        Some(RequestGuard {
            request_id: raw.to_string(),
            seq,
        }),
    )
}

async fn run_cancellable<T, Fut>(token: &CancellationToken, fut: Fut) -> Result<T, AppError>
where
    Fut: std::future::Future<Output = Result<T, AppError>>,
{
    tokio::select! {
        _ = token.cancelled() => Err(AppError::Cancelled("request cancelled".to_string())),
        res = fut => res,
    }
}

/// Subscribes to the unified backend-to-UI asynchronous event bus (compatible with
/// FRB `StreamSink<AppEvent>` and Tauri `Channel<AppEvent>` adapters).
pub fn subscribe_events() -> PrismResult<broadcast::Receiver<AppEvent>> {
    Ok(lifecycle()?.event_tx.subscribe())
}

/// Cancels an in-flight async request by its caller-supplied `request_id`.
pub fn cancel_request(request_id: &str) -> Result<bool, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let key = request_id.trim();
    if key.is_empty() {
        return Ok(false);
    }
    if let Some((_, token)) = lc.in_flight.lock().remove(key) {
        token.cancel();
        return Ok(true);
    }
    Ok(false)
}

/// Cancels every currently tracked in-flight async request.
pub fn cancel_all_requests() -> Result<usize, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let tokens: Vec<CancellationToken> = lc.in_flight.lock().drain().map(|(_, (_, t))| t).collect();
    let count = tokens.len();
    for token in tokens {
        token.cancel();
    }
    Ok(count)
}

fn ensure_plugin_runtime(lc: &CoreLifecycle) -> PrismResult<Arc<JsPluginRuntime>> {
    let mut guard = lc.plugin_runtime.lock();
    if let Some(rt) = guard.as_ref() {
        return Ok(Arc::clone(rt));
    }
    let http = current_iptv_client(lc);
    let rt = Arc::new(JsPluginRuntime::spawn(
        http,
        lc.runtime.handle().clone(),
        JsPluginLimits::default(),
    )?);
    *guard = Some(Arc::clone(&rt));
    Ok(rt)
}

fn loaded_plugin_meta(lc: &CoreLifecycle, platform: &str) -> Option<PluginManifest> {
    let key = platform.trim().to_ascii_lowercase();
    lc.loaded_plugins
        .read()
        .get(&key)
        .map(|p| p.manifest.clone())
}

fn check_plugin_policy(
    manifest: &PluginManifest,
    include_private: bool,
    is_tv_mode: bool,
) -> Result<(), AppError> {
    let policy = ContentFilterPolicy {
        allow_nsfw: include_private,
        ..ContentFilterPolicy::default()
    };
    if !policy.allows(manifest.content_rating, is_tv_mode) {
        return Err(AppError::Validation(format!(
            "plugin `{}` requires private mode unlocked (disabled on TV mode)",
            manifest.id
        )));
    }
    Ok(())
}

/// Candidate local proxy port detected on `127.0.0.1` without requiring `VpnService`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LocalProxyCandidate {
    pub name: String,
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub proxy_url: String,
    pub rtt_ms: u32,
    pub clash_api_url: Option<String>,
}

/// Lightweight parsed node from a proxy subscription (Base64 URI list, Clash YAML, or sing-box JSON).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProxySubscriptionNode {
    pub name: String,
    pub protocol: String,
    pub host: String,
    pub port: u16,
    pub raw_uri: String,
    #[serde(default)]
    pub rtt_ms: Option<u32>,
}

/// Updates the runtime proxy configuration & routing mode for live adapters, IPTV, relay, and plugins.
pub async fn set_network_proxy_async(
    default_proxy: Option<String>,
    routing_mode: Option<ProxyRoutingMode>,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let eff_routing = routing_mode.unwrap_or_else(|| *lc.current_routing_mode.read());
    let cleaned = default_proxy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let cfg_core = ProxyConfig {
        default_proxy: cleaned.clone(),
        routing_mode: eff_routing,
        ..ProxyConfig::default()
    };
    let cfg_iptv = ProxyConfig {
        default_proxy: cleaned.clone(),
        routing_mode: eff_routing,
        outbound_policy: OutboundPolicy::StrictSsrf,
        ..ProxyConfig::default()
    };
    let (new_core, new_iptv) = lc
        .runtime
        .spawn_blocking(move || {
            let core = LiveCoreClient::new(cfg_core)?;
            let iptv = StealthTlsClient::new(cfg_iptv)?;
            Ok::<_, PrismError>((Arc::new(core), Arc::new(iptv)))
        })
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)?;
    *lc.current_proxy.write() = cleaned.clone();
    *lc.current_routing_mode.write() = eff_routing;
    *lc.core_client.write() = new_core;
    *lc.iptv_client.write() = Arc::clone(&new_iptv);
    if let Some(relay_engine) = lc.relay.lock().clone() {
        relay_engine
            .update_proxy(ProxyConfig {
                default_proxy: cleaned,
                routing_mode: eff_routing,
                ..ProxyConfig::default()
            })
            .map_err(AppError::Validation)?;
    }

    // Rebuild the persistent QuickJS runtime with the new proxy client so plugin requests follow it.
    let active_plugins: Vec<VerifiedPlugin> = lc.loaded_plugins.read().values().cloned().collect();
    if !active_plugins.is_empty() {
        let rt_handle = lc.runtime.handle().clone();
        let rebuilt = lc
            .runtime
            .spawn_blocking(move || {
                let rt = Arc::new(JsPluginRuntime::spawn(
                    new_iptv,
                    rt_handle,
                    JsPluginLimits::default(),
                )?);
                for p in active_plugins {
                    rt.register(p)?;
                }
                Ok::<_, PrismError>(rt)
            })
            .await
            .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
            .map_err(AppError::from)?;
        *lc.plugin_runtime.lock() = Some(rebuilt);
    } else {
        *lc.plugin_runtime.lock() = None;
    }

    Ok(MutationAck {
        id: "network_proxy".to_string(),
        ok: true,
        updated_at_ms: now_epoch_ms(),
    })
}

/// Gracefully cancels in-flight requests, closes keepalive leases and live danmaku handles,
/// and shuts down the loopback relay server.
pub fn on_app_shutdown() -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let _ = cancel_all_requests()?;
    lc.foreground_token.lock().cancel();
    lc.lease_bindings.lock().clear();
    let leases: Vec<KeepAliveSession> = lc
        .keepalive_sessions
        .lock()
        .drain()
        .map(|(_, s)| s)
        .collect();
    for mut s in leases {
        s.stop();
    }
    let dm: Vec<LiveDanmakuHandle> = lc
        .live_danmaku_sessions
        .lock()
        .drain()
        .map(|(_, h)| h)
        .collect();
    for h in dm {
        h.stop();
    }
    let _ = relay_shutdown()?;
    Ok(MutationAck {
        id: "app_shutdown".to_string(),
        ok: true,
        updated_at_ms: now_epoch_ms(),
    })
}

pub fn core_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub fn init_core() -> PrismResult<String> {
    let _ = lifecycle()?;
    Ok(core_version().to_string())
}

/// Cancels non-essential background tasks when mobile OS suspends the app and reaps
/// cancelled live danmaku handles so callers don't poll zombie sessions after resume.
pub fn on_app_pause() -> PrismResult<()> {
    let lc = lifecycle()?;
    lc.foreground_token.lock().cancel();
    let drained: Vec<(u64, LiveDanmakuHandle)> = lc.live_danmaku_sessions.lock().drain().collect();
    for (sid, h) in drained {
        h.stop();
        emit_event(
            lc,
            AppEvent::KeepAliveDropped {
                handle_id: sid,
                platform_id: "danmaku".to_string(),
                reason: "app_paused".to_string(),
            },
        );
    }
    Ok(())
}

/// Issues a fresh foreground cancellation token when returning to foreground.
pub fn on_app_resume() -> PrismResult<()> {
    let lc = lifecycle()?;
    let mut guard = lc.foreground_token.lock();
    *guard = CancellationToken::new();
    let _handle = lc.runtime.handle();
    Ok(())
}

// ---------------------------------------------------------------------------
// Loopback Relay & Zero-Copy Recording FFI
// ---------------------------------------------------------------------------

/// Starts the local loopback relay engine if not already running and returns its bound port.
pub fn relay_ensure_started(default_proxy: Option<String>) -> PrismResult<u16> {
    let lc = lifecycle()?;
    let mut guard = lc.relay.lock();
    if let Some(ref existing) = *guard {
        return Ok(existing.port());
    }

    let effective_proxy = default_proxy.or_else(|| lc.current_proxy.read().clone());
    let eff_routing = *lc.current_routing_mode.read();
    let proxy_cfg = ProxyConfig {
        default_proxy: effective_proxy,
        routing_mode: eff_routing,
        ..ProxyConfig::default()
    };
    let handle = lc.runtime.handle().clone();
    let engine = lc
        .runtime
        .block_on(LoopbackRelayEngine::start(proxy_cfg, handle))
        .map_err(|e| PrismError::Network(format!("failed to start loopback relay: {e}")))?;
    engine.set_event_hook(Some(Arc::new(move |ev| {
        if let Ok(lc) = lifecycle() {
            let mapped = match ev {
                RelayEvent::Failover {
                    session_id,
                    from_line_id,
                    to_line_id,
                    reason,
                } => AppEvent::RelayFailover {
                    session_id,
                    from_line_id,
                    to_line_id,
                    reason,
                },
                RelayEvent::Error {
                    session_id,
                    message,
                } => AppEvent::RelayError {
                    session_id,
                    message,
                },
                RelayEvent::RecordingChanged {
                    session_id,
                    active,
                    message,
                } => AppEvent::RecordingStateChanged {
                    session_id,
                    active,
                    message,
                },
            };
            emit_event(lc, mapped);
        }
    })));
    let port = engine.port();
    *guard = Some(engine);
    Ok(port)
}

/// Registers a relay session with full failover, low-bitrate watchdog, proxy mode,
/// lease-renewal parameters, and optional dynamic cookie binding to an active lease.
pub async fn relay_register_with_config_async(
    req: RelayRegisterRequest,
) -> Result<String, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let url = lc
        .runtime
        .spawn_blocking(move || {
            let _ = relay_ensure_started(None)?;
            let lc = lifecycle()?;
            let provider: Option<HeaderProvider> =
                req.lease_handle_id
                    .and_then(|hid| match lc.keepalive_sessions.lock().get(&hid) {
                        Some(KeepAliveSession::Niconico(handle)) => {
                            let grant_arc = handle.grant_handle();
                            Some(Arc::new(move |target_url: &str| {
                                let mut h = HashMap::new();
                                if let Some(ck) = grant_arc.read().cookie_header_for(target_url) {
                                    h.insert("cookie".to_string(), ck);
                                }
                                h
                            }) as HeaderProvider)
                        }
                        _ => None,
                    });
            let bound_lease = req.lease_handle_id;
            let bound_sid = req.session_id.clone();
            let url_out = {
                let guard = lc.relay.lock();
                let engine = guard.as_ref().ok_or_else(|| {
                    PrismError::Network("loopback relay not initialized".to_string())
                })?;
                engine.register_session_with_provider(
                    StreamSessionConfig {
                        session_id: req.session_id,
                        upstream_url: req.upstream_url,
                        site: req.site,
                        network_mode: req.network_mode,
                        headers: req.headers,
                        is_flv: req.is_flv,
                        auth_token: req.auth_token,
                        backup_urls: req.backup_urls,
                        stall_timeout_ms: req.stall_timeout_ms,
                        min_bitrate_bps: req.min_bitrate_bps,
                        expires_at_ms: req.expires_at_ms,
                        lease_lead_ms: req.lease_lead_ms,
                    },
                    provider,
                )
            };
            if let Some(hid) = bound_lease {
                let mut bindings = lc.lease_bindings.lock();
                let entry = bindings.entry(hid).or_default();
                if !entry.relay_ids.contains(&bound_sid) {
                    entry.relay_ids.push(bound_sid);
                }
            }
            Ok::<_, PrismError>(url_out)
        })
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)?;
    Ok(url)
}

/// Lists sorted session IDs with active zero-copy FLV/HLS recordings.
pub fn relay_active_recordings() -> Result<Vec<String>, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let guard = lc.relay.lock();
    Ok(guard
        .as_ref()
        .map(|e| e.active_recordings())
        .unwrap_or_default())
}

/// Shuts down the loopback relay server and stops all active recordings.
pub fn relay_shutdown() -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let engine = lc.relay.lock().take();
    let stopped = engine.is_some();
    if let Some(e) = engine {
        e.shutdown();
    }
    Ok(MutationAck {
        id: "relay_shutdown".to_string(),
        ok: stopped,
        updated_at_ms: now_epoch_ms(),
    })
}

/// Registers an upstream live stream session with per-session bearer token authentication
/// and returns the ready-to-play local loopback URL (`http://127.0.0.1:<port>/stream/<id>?token=...`).
pub fn relay_register_session(
    session_id: String,
    upstream_url: String,
    site: String,
    headers: HashMap<String, String>,
    is_flv: bool,
    auth_token: Option<String>,
) -> PrismResult<String> {
    relay_register_session_with_failover(
        session_id,
        upstream_url,
        Vec::new(),
        site,
        headers,
        is_flv,
        auth_token,
        None,
    )
}

/// Registers an upstream live stream session with backup CDN failover lines and optional
fn default_network_mode_for_site(site: &str) -> NetworkMode {
    match site.trim().to_ascii_lowercase().as_str() {
        "niconico" | "twitch" | "youtube" | "kick" | "fc2live" | "tiktok" | "chzzk" | "soop"
        | "pandalive" | "twitcasting" | "showroom" | "seventeenlive" | "picarto" | "bigo"
        | "liveme" | "steambroadcast" => NetworkMode::ProxyRecommended,
        _ => NetworkMode::Direct,
    }
}

/// stall watchdog timeout override, returning the local loopback URL.
#[allow(clippy::too_many_arguments)]
pub fn relay_register_session_with_failover(
    session_id: String,
    upstream_url: String,
    backup_urls: Vec<String>,
    site: String,
    headers: HashMap<String, String>,
    is_flv: bool,
    auth_token: Option<String>,
    stall_timeout_ms: Option<u64>,
) -> PrismResult<String> {
    let _ = relay_ensure_started(None)?;
    let lc = lifecycle()?;
    let guard = lc.relay.lock();
    let engine = guard
        .as_ref()
        .ok_or_else(|| PrismError::Network("loopback relay not initialized".to_string()))?;

    let network_mode = default_network_mode_for_site(&site);
    let url = engine.register_session(StreamSessionConfig {
        session_id,
        upstream_url,
        site,
        network_mode,
        headers,
        is_flv,
        auth_token,
        backup_urls,
        stall_timeout_ms,
        min_bitrate_bps: None,
        expires_at_ms: None,
        lease_lead_ms: None,
    });
    Ok(url)
}

pub fn relay_unregister_session(session_id: &str) -> PrismResult<()> {
    let lc = lifecycle()?;
    if let Some(ref engine) = *lc.relay.lock() {
        engine.unregister_session(session_id);
    }
    Ok(())
}

/// Registers a relay session bound to an active [`stream_session_open`] lease so
/// dynamic path-scoped media cookies (e.g. Niconico CloudFront cookies) are resolved
/// per sub-playlist/segment/key request automatically.
#[allow(clippy::too_many_arguments)]
pub fn relay_register_for_lease(
    session_id: String,
    lease_handle_id: u64,
    upstream_url: String,
    backup_urls: Vec<String>,
    site: String,
    headers: HashMap<String, String>,
    is_flv: bool,
    auth_token: Option<String>,
    stall_timeout_ms: Option<u64>,
) -> PrismResult<String> {
    let _ = relay_ensure_started(None)?;
    let lc = lifecycle()?;
    let provider: Option<HeaderProvider> = match lc.keepalive_sessions.lock().get(&lease_handle_id)
    {
        Some(KeepAliveSession::Niconico(handle)) => {
            let grant_arc = handle.grant_handle();
            Some(Arc::new(move |target_url: &str| {
                let mut h = HashMap::new();
                if let Some(ck) = grant_arc.read().cookie_header_for(target_url) {
                    h.insert("cookie".to_string(), ck);
                }
                h
            }))
        }
        _ => None,
    };
    let bound_sid = session_id.clone();
    let url_out = {
        let guard = lc.relay.lock();
        let engine = guard
            .as_ref()
            .ok_or_else(|| PrismError::Network("loopback relay not initialized".to_string()))?;
        let network_mode = default_network_mode_for_site(&site);
        engine.register_session_with_provider(
            StreamSessionConfig {
                session_id,
                upstream_url,
                site,
                network_mode,
                headers,
                is_flv,
                auth_token,
                backup_urls,
                stall_timeout_ms,
                min_bitrate_bps: None,
                expires_at_ms: None,
                lease_lead_ms: None,
            },
            provider,
        )
    };
    {
        let mut bindings = lc.lease_bindings.lock();
        let entry = bindings.entry(lease_handle_id).or_default();
        if !entry.relay_ids.contains(&bound_sid) {
            entry.relay_ids.push(bound_sid);
        }
    }
    Ok(url_out)
}

/// Hot-swaps the upstream CDN URL and backup lines on an active loopback relay session
/// without dropping the local player socket or stopping an active recording.
pub fn relay_switch_route(
    session_id: &str,
    upstream_url: String,
    backup_urls: Vec<String>,
    headers: HashMap<String, String>,
    expires_at_ms: Option<i64>,
) -> PrismResult<bool> {
    let lc = lifecycle()?;
    let guard = lc.relay.lock();
    let Some(ref engine) = *guard else {
        return Ok(false);
    };
    Ok(engine.switch_upstream_route(
        session_id,
        upstream_url,
        backup_urls,
        headers,
        expires_at_ms,
    ))
}

pub fn relay_session_stats(session_id: &str) -> PrismResult<Option<RelaySessionStats>> {
    let lc = lifecycle()?;
    let guard = lc.relay.lock();
    Ok(guard.as_ref().and_then(|e| e.session_stats(session_id)))
}

/// Starts zero-copy background recording (`StreamTee`) on an active relay session.
pub fn relay_start_record(
    session_id: &str,
    output_dir: &str,
    file_prefix: String,
    max_slice_duration_secs: u64,
    max_slice_bytes: u64,
) -> PrismResult<bool> {
    let lc = lifecycle()?;
    let guard = lc.relay.lock();
    let engine = guard
        .as_ref()
        .ok_or_else(|| PrismError::Network("loopback relay not initialized".to_string()))?;
    Ok(engine.start_record(
        session_id,
        PathBuf::from(output_dir),
        file_prefix,
        max_slice_duration_secs,
        max_slice_bytes,
    ))
}

pub fn relay_stop_record(session_id: &str) -> PrismResult<bool> {
    let lc = lifecycle()?;
    let guard = lc.relay.lock();
    let Some(engine) = guard.as_ref() else {
        return Ok(false);
    };
    Ok(engine.stop_record(session_id))
}

pub fn relay_is_recording(session_id: &str) -> PrismResult<bool> {
    let lc = lifecycle()?;
    let guard = lc.relay.lock();
    let Some(engine) = guard.as_ref() else {
        return Ok(false);
    };
    Ok(engine.is_recording(session_id))
}

// ---------------------------------------------------------------------------
// Multi-CDN Failover Pool FFI
// ---------------------------------------------------------------------------

pub fn failover_session_create(lines: Vec<CdnLine>) -> PrismResult<u64> {
    let lc = lifecycle()?;
    let id = lc.next_session_id.fetch_add(1, Ordering::Relaxed);
    lc.failover_pools
        .lock()
        .insert(id, FailoverPool::new(lines));
    Ok(id)
}

pub fn failover_select_best(session_id: u64, now_ms: i64) -> PrismResult<Option<CdnLine>> {
    let lc = lifecycle()?;
    let pools = lc.failover_pools.lock();
    let pool = pools.get(&session_id).ok_or_else(|| {
        PrismError::InvalidArgument(format!("unknown failover session `{session_id}`"))
    })?;
    Ok(pool.select_best(now_ms).cloned())
}

pub fn failover_report_success(session_id: u64, line_id: &str, ttfb_ms: f64) -> PrismResult<()> {
    let lc = lifecycle()?;
    let mut pools = lc.failover_pools.lock();
    let pool = pools.get_mut(&session_id).ok_or_else(|| {
        PrismError::InvalidArgument(format!("unknown failover session `{session_id}`"))
    })?;
    pool.report_success(line_id, ttfb_ms);
    Ok(())
}

pub fn failover_report_failure(session_id: u64, line_id: &str, now_ms: i64) -> PrismResult<()> {
    let lc = lifecycle()?;
    let mut pools = lc.failover_pools.lock();
    let pool = pools.get_mut(&session_id).ok_or_else(|| {
        PrismError::InvalidArgument(format!("unknown failover session `{session_id}`"))
    })?;
    pool.report_failure(line_id, now_ms);
    Ok(())
}

pub fn failover_session_close(session_id: u64) -> PrismResult<bool> {
    let lc = lifecycle()?;
    Ok(lc.failover_pools.lock().remove(&session_id).is_some())
}

// ---------------------------------------------------------------------------
// 120Hz Frame-Batched Danmaku Pipeline FFI
// ---------------------------------------------------------------------------

pub fn danmaku_session_create(
    chat_cap: usize,
    priority_cap: usize,
    dedup_window: usize,
) -> PrismResult<u64> {
    let lc = lifecycle()?;
    let id = lc.next_session_id.fetch_add(1, Ordering::Relaxed);
    lc.danmaku_sessions.lock().insert(
        id,
        DanmakuPipeline::new(chat_cap, priority_cap, dedup_window),
    );
    Ok(id)
}

pub fn danmaku_session_ingest_packet(
    session_id: u64,
    platform: &str,
    packet: &[u8],
) -> PrismResult<usize> {
    let lc = lifecycle()?;
    let mut sessions = lc.danmaku_sessions.lock();
    let pipe = sessions.get_mut(&session_id).ok_or_else(|| {
        PrismError::InvalidArgument(format!("unknown danmaku session `{session_id}`"))
    })?;
    pipe.ingest_raw_packet(platform, packet)
}

pub fn danmaku_session_drain_frame(
    session_id: u64,
    max_batch: usize,
) -> PrismResult<Vec<DanmakuEvent>> {
    let lc = lifecycle()?;
    if let Some(handle) = lc.live_danmaku_sessions.lock().get(&session_id) {
        return Ok(handle.drain_frame_batch(max_batch));
    }
    let mut sessions = lc.danmaku_sessions.lock();
    let pipe = sessions.get_mut(&session_id).ok_or_else(|| {
        PrismError::InvalidArgument(format!("unknown danmaku session `{session_id}`"))
    })?;
    Ok(pipe.drain_frame_batch(max_batch))
}

pub fn danmaku_session_stats(session_id: u64) -> PrismResult<PipelineStats> {
    let lc = lifecycle()?;
    if let Some(handle) = lc.live_danmaku_sessions.lock().get(&session_id) {
        return Ok(handle.stats());
    }
    let sessions = lc.danmaku_sessions.lock();
    let pipe = sessions.get(&session_id).ok_or_else(|| {
        PrismError::InvalidArgument(format!("unknown danmaku session `{session_id}`"))
    })?;
    Ok(pipe.stats())
}

pub fn danmaku_session_last_error(session_id: u64) -> PrismResult<Option<String>> {
    let lc = lifecycle()?;
    if let Some(handle) = lc.live_danmaku_sessions.lock().get(&session_id) {
        return Ok(handle.last_error());
    }
    Ok(None)
}

pub fn danmaku_session_close(session_id: u64) -> PrismResult<bool> {
    let lc = lifecycle()?;
    if let Some(handle) = lc.live_danmaku_sessions.lock().remove(&session_id) {
        handle.stop();
        return Ok(true);
    }
    Ok(lc.danmaku_sessions.lock().remove(&session_id).is_some())
}

// ---------------------------------------------------------------------------
// Account Session Vault & Visible WebView Auth FFI (Android WebView / WebView2)
// ---------------------------------------------------------------------------

fn decode_master_key_hex(master_key_hex: &str) -> PrismResult<[u8; 32]> {
    let raw = hex::decode(master_key_hex.trim())
        .map_err(|e| PrismError::Credential(format!("invalid master key hex: {e}")))?;
    raw.try_into().map_err(|_| {
        PrismError::Credential("master key must be exactly 32 bytes (64 hex chars)".to_string())
    })
}

fn require_session_manager() -> PrismResult<Arc<SessionManager>> {
    let lc = lifecycle()?;
    lc.session_manager
        .lock()
        .clone()
        .ok_or_else(|| PrismError::Credential("session vault not configured".to_string()))
}

fn resolve_effective_cookie(
    platform: &str,
    explicit_cookie: Option<&str>,
) -> (Option<String>, bool) {
    if let Some(ck) = explicit_cookie.map(str::trim).filter(|s| !s.is_empty()) {
        return (Some(ck.to_string()), false);
    }
    let Ok(lc) = lifecycle() else {
        return (None, false);
    };
    let Some(mgr) = lc.session_manager.lock().clone() else {
        return (None, false);
    };
    match mgr.get_cookie(platform, Some(DEFAULT_PROFILE)) {
        Ok(Some(ck)) => (Some(ck), true),
        _ => (None, false),
    }
}

fn handle_auth_error<T>(
    platform: &str,
    used_stored_cookie: bool,
    res: PrismResult<T>,
) -> PrismResult<T> {
    if used_stored_cookie {
        if let Err(PrismError::NeedsLogin(ref reason)) = res {
            if let Ok(lc) = lifecycle() {
                if let Some(mgr) = lc.session_manager.lock().clone() {
                    let _ = mgr.mark_expired(platform, Some(DEFAULT_PROFILE));
                }
                emit_event(
                    lc,
                    AppEvent::AuthExpired {
                        platform_id: platform.trim().to_ascii_lowercase(),
                        profile_id: DEFAULT_PROFILE.to_string(),
                        challenge: AuthChallenge {
                            platform_id: platform.trim().to_ascii_lowercase(),
                            status: CredentialStatus::Expired,
                            reason: reason.clone(),
                            login_spec: core_auth_login_spec(platform),
                        },
                    },
                );
            }
        }
    }
    res
}

/// Configures the encrypted SQLite session vault using a 32-byte (64 hex char) master key
/// supplied by the host OS keystore (Android Keystore / Windows DPAPI / macOS Keychain).
pub fn auth_configure_vault(db_path: &str, master_key_hex: &str) -> PrismResult<()> {
    let lc = lifecycle()?;
    let key = decode_master_key_hex(master_key_hex)?;
    let mgr = Arc::new(SessionManager::open_with_key(db_path, key)?);
    *lc.session_manager.lock() = Some(mgr);
    Ok(())
}

/// Returns the data-driven visible WebView login specification for a built-in site or loaded plugin.
pub fn auth_login_spec(platform: &str) -> Option<AuthLoginSpec> {
    if let Some(spec) = core_auth_login_spec(platform) {
        return Some(spec);
    }
    let lc = lifecycle().ok()?;
    let key = platform.trim().to_ascii_lowercase();
    lc.loaded_plugins
        .read()
        .get(&key)
        .and_then(|p| p.manifest.auth_spec.clone())
}

/// Stores a sanitized session Cookie string captured from visible WebView login or user input.
pub fn auth_set_cookie(platform: &str, profile: Option<&str>, raw_cookie: &str) -> PrismResult<()> {
    let mgr = require_session_manager()?;
    mgr.set_cookie(platform, profile, raw_cookie)
}

/// Imports active cookies from a Netscape `cookies.txt` export strictly scoped to platform domains.
pub fn auth_import_netscape_cookies(
    platform: &str,
    profile: Option<&str>,
    cookies_txt: &str,
    extra_domain: Option<&str>,
) -> PrismResult<usize> {
    let mgr = require_session_manager()?;
    let mut domains = cookie_domains_for_platform(platform);
    if let Ok(lc) = lifecycle() {
        let key = platform.trim().to_ascii_lowercase();
        if let Some(spec) = lc
            .loaded_plugins
            .read()
            .get(&key)
            .and_then(|p| p.manifest.auth_spec.as_ref())
        {
            for d in &spec.cookie_domains {
                if !domains
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(d))
                {
                    domains.push(d.to_ascii_lowercase());
                }
            }
        }
    }
    if let Some(d) = extra_domain.map(str::trim).filter(|s| !s.is_empty()) {
        if !domains
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(d))
        {
            domains.push(d.to_ascii_lowercase());
        }
    }
    mgr.import_netscape_cookies(platform, profile, cookies_txt, &domains)
}

/// Lists non-secret session metadata only (never returns plaintext cookies).
pub fn auth_list_sessions() -> PrismResult<Vec<AccountSessionMeta>> {
    let mgr = require_session_manager()?;
    mgr.list_sessions()
}

pub fn auth_delete_session(platform: &str, profile: Option<&str>) -> PrismResult<bool> {
    let mgr = require_session_manager()?;
    mgr.delete_session(platform, profile)
}

pub fn auth_status(platform: &str, profile: Option<&str>) -> PrismResult<CredentialStatus> {
    let mgr = require_session_manager()?;
    mgr.status_of(platform, profile)
}

pub fn auth_challenge_for(platform: &str, reason: &str) -> PrismResult<AuthChallenge> {
    let status = lifecycle()
        .ok()
        .and_then(|lc| lc.session_manager.lock().clone())
        .and_then(|mgr| mgr.status_of(platform, Some(DEFAULT_PROFILE)).ok())
        .unwrap_or(CredentialStatus::Missing);
    Ok(AuthChallenge {
        platform_id: platform.trim().to_ascii_lowercase(),
        status,
        reason: reason.to_string(),
        login_spec: core_auth_login_spec(platform),
    })
}

/// Fetches live room metadata from a registered platform (auto-injects vault cookie if configured).
pub fn fetch_room_detail(
    platform: &str,
    room_id: &str,
    cookie: Option<&str>,
) -> PrismResult<RoomSnapshot> {
    let lc = lifecycle()?;
    let client = current_core_client(lc);
    let (eff_cookie, used_vault) = resolve_effective_cookie(platform, cookie);
    let res =
        lc.runtime
            .block_on(client.fetch_room_detail(platform, room_id, eff_cookie.as_deref()));
    handle_auth_error(platform, used_vault, res)
}

/// Resolves playable qualities and ordered CDN stream lines for a live room.
pub fn fetch_play_resolution(
    platform: &str,
    room_id: &str,
    quality_id: Option<&str>,
    cookie: Option<&str>,
) -> PrismResult<PlayResolution> {
    let lc = lifecycle()?;
    let client = current_core_client(lc);
    let (eff_cookie, used_vault) = resolve_effective_cookie(platform, cookie);
    let res = lc.runtime.block_on(client.fetch_play_resolution(
        platform,
        room_id,
        quality_id,
        eff_cookie.as_deref(),
    ));
    handle_auth_error(platform, used_vault, res)
}

/// Opens a playback session lease, holding a persistent `keepSeat` / control WebSocket
/// open for `niconico` and `fc2live` so HLS playlists stay authorized until closed.
pub fn stream_session_open(
    platform: &str,
    room_id: &str,
    quality_id: Option<&str>,
    cookie: Option<&str>,
) -> PrismResult<StreamSessionLease> {
    let lc = lifecycle()?;
    let client = current_core_client(lc);
    let (eff_cookie, used_vault) = resolve_effective_cookie(platform, cookie);
    let norm = platform.trim().to_ascii_lowercase();
    match norm.as_str() {
        "niconico" => {
            let res = lc.runtime.block_on(client.open_niconico_seat(
                room_id,
                eff_cookie.as_deref(),
                true,
            ));
            let handle = handle_auth_error(platform, used_vault, res)?;
            let resolution = handle.play_resolution(quality_id)?;
            let message_server_uri = handle.message_server_uri();
            let keepalive_active = handle.is_alive();
            let id = lc.next_session_id.fetch_add(1, Ordering::Relaxed);
            lc.keepalive_sessions
                .lock()
                .insert(id, KeepAliveSession::Niconico(handle));
            Ok(StreamSessionLease {
                handle_id: Some(id),
                resolution,
                message_server_uri,
                keepalive_active,
            })
        }
        "fc2live" => {
            let res = lc
                .runtime
                .block_on(client.open_fc2_control(room_id, eff_cookie.as_deref()));
            let handle = handle_auth_error(platform, used_vault, res)?;
            let resolution =
                handle.play_resolution(quality_id, eff_cookie.as_deref().unwrap_or(""));
            let keepalive_active = handle.is_alive();
            let id = lc.next_session_id.fetch_add(1, Ordering::Relaxed);
            lc.keepalive_sessions
                .lock()
                .insert(id, KeepAliveSession::Fc2(handle));
            Ok(StreamSessionLease {
                handle_id: Some(id),
                resolution,
                message_server_uri: None,
                keepalive_active,
            })
        }
        _ => {
            let res = lc.runtime.block_on(client.fetch_play_resolution(
                platform,
                room_id,
                quality_id,
                eff_cookie.as_deref(),
            ));
            let resolution = handle_auth_error(platform, used_vault, res)?;
            Ok(StreamSessionLease {
                handle_id: None,
                resolution,
                message_server_uri: None,
                keepalive_active: false,
            })
        }
    }
}

pub fn stream_session_is_alive(handle_id: u64) -> PrismResult<bool> {
    let lc = lifecycle()?;
    Ok(lc
        .keepalive_sessions
        .lock()
        .get(&handle_id)
        .is_some_and(KeepAliveSession::is_alive))
}

pub fn stream_session_last_error(handle_id: u64) -> PrismResult<Option<String>> {
    let lc = lifecycle()?;
    Ok(lc
        .keepalive_sessions
        .lock()
        .get(&handle_id)
        .and_then(KeepAliveSession::last_error))
}

pub fn stream_session_close(handle_id: u64) -> PrismResult<bool> {
    let lc = lifecycle()?;
    let removed = if let Some(mut sess) = lc.keepalive_sessions.lock().remove(&handle_id) {
        sess.stop();
        true
    } else {
        false
    };
    if let Some(children) = lc.lease_bindings.lock().remove(&handle_id) {
        let (relay_ids, danmaku_ids) = (children.relay_ids, children.danmaku_ids);
        if let Some(ref engine) = *lc.relay.lock() {
            for rid in relay_ids {
                engine.unregister_session(&rid);
            }
        }
        let mut dm_map = lc.live_danmaku_sessions.lock();
        for did in danmaku_ids {
            if let Some(h) = dm_map.remove(&did) {
                h.stop();
            }
        }
    }
    Ok(removed)
}

/// Starts live danmaku using an already-open `niconico` seat lease's `messageServer.viewUri`
/// (avoiding a duplicate watch-page fetch and second seat WebSocket handshake).
pub fn stream_session_danmaku_connect(
    handle_id: u64,
    chat_cap: usize,
    priority_cap: usize,
    dedup_window: usize,
) -> PrismResult<u64> {
    let lc = lifecycle()?;
    let endpoint = match lc.keepalive_sessions.lock().get(&handle_id) {
        Some(KeepAliveSession::Niconico(h)) => {
            let view_uri = h.message_server_uri().ok_or_else(|| {
                PrismError::StreamUnavailable(format!(
                    "niconico seat lease `{handle_id}` has no NDGR messageServer.viewUri"
                ))
            })?;
            let mut headers = std::collections::BTreeMap::new();
            headers.insert(
                "origin".to_string(),
                prism_core::sites::niconico::NICO_ORIGIN.to_string(),
            );
            headers.insert(
                "referer".to_string(),
                format!("{}/", prism_core::sites::niconico::NICO_ORIGIN),
            );
            headers.insert(
                "user-agent".to_string(),
                prism_core::sites::niconico::NICO_UA.to_string(),
            );
            prism_core_types::DanmakuEndpoint {
                platform_id: "niconico".to_string(),
                room_id: h.program_id.clone(),
                urls: vec![view_uri],
                token: String::new(),
                uid: 0,
                buvid: String::new(),
                headers,
            }
        }
        Some(_) => {
            return Err(PrismError::InvalidArgument(format!(
                "lease `{handle_id}` does not expose a shared danmaku endpoint"
            )));
        }
        None => {
            return Err(PrismError::InvalidArgument(format!(
                "unknown stream lease `{handle_id}`"
            )));
        }
    };
    let parent_cancel = lc.foreground_token.lock().clone();
    let handle = LiveDanmakuHandle::spawn_with_proxy(
        endpoint,
        current_proxy_config(lc),
        parent_cancel,
        chat_cap,
        priority_cap,
        dedup_window,
        lc.runtime.handle(),
    )?;
    let id = lc.next_session_id.fetch_add(1, Ordering::Relaxed);
    lc.live_danmaku_sessions.lock().insert(id, handle);
    {
        let mut bindings = lc.lease_bindings.lock();
        let entry = bindings.entry(handle_id).or_default();
        if !entry.danmaku_ids.contains(&id) {
            entry.danmaku_ids.push(id);
        }
    }
    Ok(id)
}

/// Fetches a page of popular live rooms from a registered platform (general content only).
pub fn fetch_popular(platform: &str, page: u32, page_size: u32) -> PrismResult<LiveRoomPage> {
    fetch_popular_with_policy(platform, page, page_size, false)
}

/// Fetches a page of popular live rooms with explicit private mode inclusion policy (ADR-008).
pub fn fetch_popular_with_policy(
    platform: &str,
    page: u32,
    page_size: u32,
    include_nsfw: bool,
) -> PrismResult<LiveRoomPage> {
    let lc = lifecycle()?;
    let client = current_core_client(lc);
    lc.runtime
        .block_on(client.fetch_popular_with_policy(platform, page, page_size, include_nsfw))
}

/// Searches live rooms on a registered platform (general content only).
pub fn search_rooms(platform: &str, keyword: &str, page: u32) -> PrismResult<LiveRoomPage> {
    search_rooms_with_policy(platform, keyword, page, false)
}

/// Searches live rooms with explicit private mode inclusion policy (ADR-008).
pub fn search_rooms_with_policy(
    platform: &str,
    keyword: &str,
    page: u32,
    include_nsfw: bool,
) -> PrismResult<LiveRoomPage> {
    let lc = lifecycle()?;
    let client = current_core_client(lc);
    lc.runtime
        .block_on(client.search_rooms_with_policy(platform, keyword, page, include_nsfw))
}

/// Connects a live WebSocket danmaku session bound to the mobile foreground cancellation token.
/// Drain events with [`danmaku_session_drain_frame`] and disconnect with [`danmaku_session_close`].
pub fn danmaku_connect_live(
    platform: &str,
    room_id: &str,
    cookie: Option<&str>,
    chat_cap: usize,
    priority_cap: usize,
    dedup_window: usize,
) -> PrismResult<u64> {
    let lc = lifecycle()?;
    let client = current_core_client(lc);
    let (eff_cookie, used_vault) = resolve_effective_cookie(platform, cookie);
    let endpoint_res = lc.runtime.block_on(client.fetch_danmaku_endpoint(
        platform,
        room_id,
        eff_cookie.as_deref(),
    ));
    let endpoint = handle_auth_error(platform, used_vault, endpoint_res)?;
    let parent_cancel = lc.foreground_token.lock().clone();
    let handle = LiveDanmakuHandle::spawn_with_proxy(
        endpoint,
        current_proxy_config(lc),
        parent_cancel,
        chat_cap,
        priority_cap,
        dedup_window,
        lc.runtime.handle(),
    )?;
    let id = lc.next_session_id.fetch_add(1, Ordering::Relaxed);
    lc.live_danmaku_sessions.lock().insert(id, handle);
    Ok(id)
}

pub fn store_upsert_iptv_subscription(
    db_path: Option<&str>,
    sub: &IptvSubscriptionRecord,
) -> PrismResult<()> {
    open_store_opt(db_path.map(ToString::to_string))?.upsert_iptv_subscription(sub)
}

pub fn store_list_iptv_subscriptions(
    db_path: Option<&str>,
    policy: &ContentFilterPolicy,
    is_tv_mode: bool,
) -> PrismResult<Vec<IptvSubscriptionRecord>> {
    open_store_opt(db_path.map(ToString::to_string))?.list_iptv_subscriptions(policy, is_tv_mode)
}

pub fn store_delete_iptv_subscription(db_path: Option<&str>, id: &str) -> PrismResult<bool> {
    open_store_opt(db_path.map(ToString::to_string))?.delete_iptv_subscription(id)
}

// ---------------------------------------------------------------------------
// Non-blocking `spawn_blocking` Store & Optimistic-UI FFI (structured AppError)
// ---------------------------------------------------------------------------

fn open_store_opt(db_path: Option<String>) -> PrismResult<Arc<PrismStore>> {
    let lc = lifecycle()?;
    let cleaned = db_path
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let cache_key = match cleaned.as_ref() {
        Some(raw_path) => std::fs::canonicalize(raw_path)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| raw_path.clone()),
        None => "__in_memory__".to_string(),
    };
    let mut pool = lc.store_pool.lock();
    if let Some(existing) = pool.get(&cache_key) {
        return Ok(Arc::clone(existing));
    }
    let cache = Arc::new(LruFollowSummaryCache::new(
        FOLLOW_CACHE_MAX_ENTRIES,
        Duration::from_secs(FOLLOW_CACHE_TTL_SECS),
    ));
    let store = match cleaned {
        Some(raw_path) => Arc::new(PrismStore::open_with_cache(&raw_path, cache)?),
        None => Arc::new(PrismStore::open_in_memory_with_cache(cache)?),
    };
    pool.insert(cache_key, Arc::clone(&store));
    Ok(store)
}

pub async fn store_upsert_follow_async(
    db_path: Option<String>,
    record: FollowRecord,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.upsert_follow_ack(&record))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_remove_follow_async(
    db_path: Option<String>,
    platform_id: String,
    room_id: String,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.remove_follow_ack(&platform_id, &room_id))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_list_follows_summary_page_async(
    db_path: Option<String>,
    policy: ContentFilterPolicy,
    is_tv_mode: bool,
    custom_space_id: Option<String>,
    cursor: Option<PageCursor>,
    limit: usize,
) -> Result<CursorPage<FollowSummary>, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || {
            open_store_opt(db_path)?.list_follows_summary_page(
                &policy,
                is_tv_mode,
                custom_space_id.as_deref(),
                cursor.as_ref(),
                limit,
            )
        })
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_get_follow_detail_async(
    db_path: Option<String>,
    platform_id: String,
    room_id: String,
) -> Result<Option<FollowRecord>, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.get_follow_detail(&platform_id, &room_id))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_record_history_async(
    db_path: Option<String>,
    entry: WatchHistoryEntry,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.record_watch_history_ack(&entry))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_list_history_page_async(
    db_path: Option<String>,
    cursor: Option<PageCursor>,
    limit: usize,
) -> Result<CursorPage<WatchHistoryEntry>, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || {
            open_store_opt(db_path)?.recent_history_page(cursor.as_ref(), limit)
        })
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

/// Runs transactional v5 backup import off the async reactor while streaming progress events
/// (maps cleanly onto FRB `StreamSink<ProgressEvent>` or any IPC progress channel).
pub async fn import_v5_follows_with_progress<F>(
    db_path: Option<String>,
    json_payload: String,
    task_id: String,
    on_progress: F,
) -> Result<ImportReport, AppError>
where
    F: FnMut(ProgressEvent) + Send + 'static,
{
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || {
            let store = open_store_opt(db_path)?;
            import_v5_follows_json_with_progress(&store, &json_payload, &task_id, on_progress)
        })
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

/// Non-generic variant of v5 backup import that streams `AppEvent::TaskProgress`
/// directly to the global event bus (ready for FRB `StreamSink` / Tauri `Channel`).
pub async fn import_v5_follows_channel_async(
    request_id: Option<String>,
    db_path: Option<String>,
    json_payload: String,
    task_id: String,
) -> Result<ImportReport, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let (token, _guard) = register_request(lc, request_id.as_deref());
    let task_id_done = task_id.clone();
    let fut = async move {
        lc.runtime
            .spawn_blocking(move || {
                let store = open_store_opt(db_path)?;
                import_v5_follows_json_with_progress(&store, &json_payload, &task_id, |ev| {
                    if let Ok(lc_inner) = lifecycle() {
                        emit_event(lc_inner, AppEvent::TaskProgress(ev));
                    }
                })
            })
            .await
            .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
            .map_err(AppError::from)
    };
    let res = run_cancellable(&token, fut).await;
    if matches!(res, Err(AppError::Cancelled(_))) {
        emit_event(
            lc,
            AppEvent::TaskProgress(ProgressEvent {
                task_id: task_id_done,
                stage: "cancelled".to_string(),
                current: 0,
                total: 0,
                message: "导入已取消".to_string(),
                done: true,
            }),
        );
    }
    res
}

pub async fn store_upsert_space_async(
    db_path: Option<String>,
    space: SpaceCollection,
    sort_order: i64,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.upsert_space_ack(&space, sort_order))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_delete_space_async(
    db_path: Option<String>,
    id: String,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.delete_space_ack(&id))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_list_spaces_async(
    db_path: Option<String>,
    policy: ContentFilterPolicy,
    is_tv_mode: bool,
) -> Result<Vec<SpaceCollection>, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.list_spaces(&policy, is_tv_mode))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_get_content_filter_policy_async(
    db_path: Option<String>,
) -> Result<ContentFilterPolicy, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.get_content_filter_policy())
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_set_content_filter_policy_async(
    db_path: Option<String>,
    policy: ContentFilterPolicy,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.set_content_filter_policy_ack(&policy))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_move_follows_to_space_async(
    db_path: Option<String>,
    targets: Vec<FollowRef>,
    custom_space_id: Option<String>,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || {
            let keys: Vec<(String, String)> = targets
                .into_iter()
                .map(|r| (r.platform_id, r.room_id))
                .collect();
            open_store_opt(db_path)?.move_follows_to_space_ack(&keys, custom_space_id.as_deref())
        })
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_export_follows_json_async(
    db_path: Option<String>,
    policy: ContentFilterPolicy,
    is_tv_mode: bool,
) -> Result<String, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.export_follows_json(&policy, is_tv_mode))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_delete_history_async(
    db_path: Option<String>,
    id: String,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.delete_watch_history_ack(&id))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_clear_history_async(db_path: Option<String>) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.clear_watch_history_ack())
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_upsert_iptv_subscription_async(
    db_path: Option<String>,
    sub: IptvSubscriptionRecord,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.upsert_iptv_subscription_ack(&sub))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_list_iptv_subscriptions_page_async(
    db_path: Option<String>,
    policy: ContentFilterPolicy,
    is_tv_mode: bool,
    cursor: Option<PageCursor>,
    limit: usize,
) -> Result<CursorPage<IptvSubscriptionRecord>, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || {
            open_store_opt(db_path)?.list_iptv_subscriptions_page(
                &policy,
                is_tv_mode,
                cursor.as_ref(),
                limit,
            )
        })
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_delete_iptv_subscription_async(
    db_path: Option<String>,
    id: String,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.delete_iptv_subscription_ack(&id))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_upsert_plugin_async(
    db_path: Option<String>,
    plugin: PluginRecord,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.upsert_plugin_record_ack(&plugin))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_set_plugin_enabled_async(
    db_path: Option<String>,
    id: String,
    enabled: bool,
    policy: ContentFilterPolicy,
    is_tv_mode: bool,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let key = id.trim().to_ascii_lowercase();
    let (ack, record) = lc
        .runtime
        .spawn_blocking(move || {
            let store = open_store_opt(db_path)?;
            let ack = store.set_plugin_enabled_ack(&id, enabled)?;
            let rec = if enabled {
                let all = store.list_plugin_records(&policy, is_tv_mode)?;
                all.into_iter().find(|p| p.id.eq_ignore_ascii_case(&id))
            } else {
                None
            };
            Ok::<_, PrismError>((ack, rec))
        })
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)?;

    if enabled {
        if let Some(rec) = record {
            if !rec.manifest_json.is_empty() && !rec.script_source.is_empty() {
                if let Ok(manifest) = serde_json::from_str::<PluginManifest>(&rec.manifest_json) {
                    if let Ok(verified) = verify_plugin_bundle(
                        manifest,
                        rec.script_source.as_bytes(),
                        &PluginVerifyOptions {
                            allow_unsigned_local_dev: true,
                            ..PluginVerifyOptions::default()
                        },
                        &policy,
                        is_tv_mode,
                    ) {
                        if let Ok(rt) = ensure_plugin_runtime(lc) {
                            let _ = rt.register(verified.clone());
                            lc.loaded_plugins.write().insert(key, verified);
                        }
                    }
                }
            }
        }
    } else {
        lc.loaded_plugins.write().remove(&key);
        if let Some(rt) = lc.plugin_runtime.lock().clone() {
            rt.unregister(&key);
        }
    }
    Ok(ack)
}

pub async fn store_list_plugins_async(
    db_path: Option<String>,
    policy: ContentFilterPolicy,
    is_tv_mode: bool,
) -> Result<Vec<PluginRecord>, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.list_plugin_records(&policy, is_tv_mode))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_delete_plugin_async(
    db_path: Option<String>,
    id: String,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let key = id.trim().to_ascii_lowercase();
    lc.loaded_plugins.write().remove(&key);
    if let Some(rt) = lc.plugin_runtime.lock().clone() {
        rt.unregister(&key);
    }
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.delete_plugin_record_ack(&id))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

/// Verifies a QuickJS-NG plugin bundle, registers it in the persistent runtime,
/// and persists its full manifest & script in the local store.
#[allow(clippy::too_many_arguments)]
pub async fn install_plugin_bundle_async(
    db_path: Option<String>,
    manifest_json: String,
    script_bytes: Vec<u8>,
    trusted_pubkeys_hex: Vec<String>,
    allow_unsigned_local_dev: bool,
    source_url: Option<String>,
    policy: ContentFilterPolicy,
    is_tv_mode: bool,
) -> Result<PluginRecord, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let manifest: PluginManifest = serde_json::from_str(&manifest_json)
        .map_err(|e| AppError::Validation(format!("invalid plugin manifest: {e}")))?;
    let verified = verify_plugin_bundle(
        manifest,
        &script_bytes,
        &PluginVerifyOptions {
            trusted_pubkeys_hex,
            allow_unsigned_local_dev,
        },
        &policy,
        is_tv_mode,
    )
    .map_err(AppError::from)?;
    let id_norm = verified.manifest.id.trim().to_ascii_lowercase();
    let record = PluginRecord {
        id: id_norm.clone(),
        name: verified.manifest.name.clone(),
        version: verified.manifest.version.clone(),
        sha256_hex: verified.manifest.script_sha256_hex.clone(),
        enabled: true,
        source_url,
        content_rating: verified.manifest.content_rating,
        manifest_json,
        script_source: verified.script_source.clone(),
        updated_at_ms: now_epoch_ms(),
    };
    let rec_for_db = record.clone();
    lc.runtime
        .spawn_blocking(move || open_store_opt(db_path)?.upsert_plugin_record_ack(&rec_for_db))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)?;
    let rt = ensure_plugin_runtime(lc).map_err(AppError::from)?;
    rt.register(verified.clone()).map_err(AppError::from)?;
    lc.loaded_plugins.write().insert(id_norm, verified);
    Ok(record)
}

/// Synchronizes the live QuickJS-NG plugin runtime with persisted records permitted
/// under the current `ContentFilterPolicy` and TV-safe lock (immediately unloading
/// restricted plugins when Private Space locks or TV mode turns on).
pub async fn load_plugins_from_store_async(
    db_path: Option<String>,
    policy: ContentFilterPolicy,
    is_tv_mode: bool,
) -> Result<Vec<PluginRecord>, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let rows = lc
        .runtime
        .spawn_blocking(move || open_store_opt(db_path)?.list_plugin_records(&policy, is_tv_mode))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)?;

    let allowed_ids: std::collections::HashSet<String> = rows
        .iter()
        .filter(|r| r.enabled)
        .map(|r| r.id.trim().to_ascii_lowercase())
        .collect();

    // Unload any previously registered plugins that are now disabled or restricted.
    let stale_ids: Vec<String> = lc
        .loaded_plugins
        .read()
        .keys()
        .filter(|k| !allowed_ids.contains(*k))
        .cloned()
        .collect();
    if !stale_ids.is_empty() {
        let mut loaded = lc.loaded_plugins.write();
        let rt_opt = lc.plugin_runtime.lock().clone();
        for sid in stale_ids {
            loaded.remove(&sid);
            if let Some(ref rt) = rt_opt {
                rt.unregister(&sid);
            }
        }
    }

    // Register enabled records whose manifest & script payloads are stored locally.
    let mut to_register = Vec::new();
    for r in &rows {
        if !r.enabled || r.manifest_json.is_empty() || r.script_source.is_empty() {
            continue;
        }
        let Ok(manifest) = serde_json::from_str::<PluginManifest>(&r.manifest_json) else {
            continue;
        };
        if let Ok(verified) = verify_plugin_bundle(
            manifest,
            r.script_source.as_bytes(),
            &PluginVerifyOptions {
                allow_unsigned_local_dev: true,
                ..PluginVerifyOptions::default()
            },
            &policy,
            is_tv_mode,
        ) {
            to_register.push(verified);
        }
    }
    if !to_register.is_empty() {
        let rt = ensure_plugin_runtime(lc).map_err(AppError::from)?;
        let mut loaded = lc.loaded_plugins.write();
        for verified in to_register {
            let key = verified.manifest.id.trim().to_ascii_lowercase();
            if rt.register(verified.clone()).is_ok() {
                loaded.insert(key, verified);
            }
        }
    }

    Ok(rows)
}

// ---------------------------------------------------------------------------
// Non-blocking Cancellable Auth, Live, Batch Probe, IPTV & Plugin Async APIs
// ---------------------------------------------------------------------------

pub async fn auth_configure_vault_async(
    db_path: String,
    master_key_hex: String,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || auth_configure_vault(&db_path, &master_key_hex))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)?;
    Ok(MutationAck {
        id: "auth_vault".to_string(),
        ok: true,
        updated_at_ms: now_epoch_ms(),
    })
}

pub async fn auth_set_cookie_async(
    platform: String,
    profile: Option<String>,
    raw_cookie: String,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let id = format!(
        "{}:{}",
        platform.trim().to_ascii_lowercase(),
        profile.as_deref().unwrap_or(DEFAULT_PROFILE)
    );
    lc.runtime
        .spawn_blocking(move || auth_set_cookie(&platform, profile.as_deref(), &raw_cookie))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)?;
    Ok(MutationAck {
        id,
        ok: true,
        updated_at_ms: now_epoch_ms(),
    })
}

pub async fn auth_delete_session_async(
    platform: String,
    profile: Option<String>,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let id = format!(
        "{}:{}",
        platform.trim().to_ascii_lowercase(),
        profile.as_deref().unwrap_or(DEFAULT_PROFILE)
    );
    let removed = lc
        .runtime
        .spawn_blocking(move || auth_delete_session(&platform, profile.as_deref()))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)?;
    Ok(MutationAck {
        id,
        ok: removed,
        updated_at_ms: now_epoch_ms(),
    })
}

/// Encrypts and persists an app secret (strictly isolated under `app_secret:`)
/// inside the XChaCha20-Poly1305 SQLite vault; empty values delete the secret.
pub async fn vault_set_app_secret_async(
    key: String,
    value: String,
) -> Result<MutationAck, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let ack_id = key.trim().to_string();
    lc.runtime
        .spawn_blocking(move || require_session_manager()?.set_app_secret(&key, &value))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)?;
    Ok(MutationAck {
        id: ack_id,
        ok: true,
        updated_at_ms: now_epoch_ms(),
    })
}

/// Reads and decrypts an app secret isolated under `app_secret:` from the vault.
pub async fn vault_get_app_secret_async(key: String) -> Result<Option<String>, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || require_session_manager()?.get_app_secret(&key))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

/// Deletes an app secret isolated under `app_secret:` from the vault.
pub async fn vault_delete_app_secret_async(key: String) -> Result<bool, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || require_session_manager()?.delete_app_secret(&key))
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn auth_list_sessions_async() -> Result<Vec<AccountSessionMeta>, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(auth_list_sessions)
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn fetch_popular_async(
    request_id: Option<String>,
    platform: String,
    page: u32,
    page_size: u32,
    include_nsfw: bool,
) -> Result<LiveRoomPage, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    if let Some(meta) = loaded_plugin_meta(lc, &platform) {
        check_plugin_policy(&meta, include_nsfw, false)?;
        let rt = ensure_plugin_runtime(lc).map_err(AppError::from)?;
        let (eff_cookie, _) = resolve_effective_cookie(&meta.id, None);
        let pid = meta.id.clone();
        return lc
            .runtime
            .spawn_blocking(move || {
                rt.fetch_popular_with_cookie(&pid, page.max(1), eff_cookie.as_deref())
            })
            .await
            .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
            .map_err(AppError::from);
    }
    let (token, _guard) = register_request(lc, request_id.as_deref());
    let client = current_core_client(lc);
    run_cancellable(&token, async move {
        client
            .fetch_popular_with_policy(&platform, page, page_size, include_nsfw)
            .await
            .map_err(AppError::from)
    })
    .await
}

pub async fn search_rooms_async(
    request_id: Option<String>,
    platform: String,
    keyword: String,
    page: u32,
    include_nsfw: bool,
) -> Result<LiveRoomPage, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    if let Some(meta) = loaded_plugin_meta(lc, &platform) {
        check_plugin_policy(&meta, include_nsfw, false)?;
        let rt = ensure_plugin_runtime(lc).map_err(AppError::from)?;
        let (eff_cookie, _) = resolve_effective_cookie(&meta.id, None);
        let pid = meta.id.clone();
        return lc
            .runtime
            .spawn_blocking(move || {
                rt.search_rooms_with_cookie(&pid, &keyword, page.max(1), eff_cookie.as_deref())
            })
            .await
            .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
            .map_err(AppError::from);
    }
    let (token, _guard) = register_request(lc, request_id.as_deref());
    let client = current_core_client(lc);
    let (eff_cookie, _) = resolve_effective_cookie(&platform, None);
    run_cancellable(&token, async move {
        client
            .search_rooms_with_context(
                &platform,
                &keyword,
                page,
                include_nsfw,
                eff_cookie.as_deref(),
            )
            .await
            .map_err(AppError::from)
    })
    .await
}

pub async fn fetch_room_detail_async(
    request_id: Option<String>,
    platform: String,
    room_id: String,
    cookie: Option<String>,
    include_private: bool,
    is_tv_mode: bool,
) -> Result<RoomSnapshot, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let (eff_cookie, used_vault) = resolve_effective_cookie(&platform, cookie.as_deref());
    if let Some(meta) = loaded_plugin_meta(lc, &platform) {
        check_plugin_policy(&meta, include_private, is_tv_mode)?;
        let rt = ensure_plugin_runtime(lc).map_err(AppError::from)?;
        let pid = meta.id.clone();
        return lc
            .runtime
            .spawn_blocking(move || {
                let res = rt.fetch_room_info_with_cookie(&pid, &room_id, eff_cookie.as_deref());
                handle_auth_error(&pid, used_vault, res)
            })
            .await
            .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
            .map_err(AppError::from);
    }
    let (token, _guard) = register_request(lc, request_id.as_deref());
    let client = current_core_client(lc);
    run_cancellable(&token, async move {
        let res = client
            .fetch_room_detail(&platform, &room_id, eff_cookie.as_deref())
            .await;
        handle_auth_error(&platform, used_vault, res).map_err(AppError::from)
    })
    .await
}

pub async fn fetch_play_resolution_async(
    request_id: Option<String>,
    platform: String,
    room_id: String,
    quality_id: Option<String>,
    cookie: Option<String>,
    include_private: bool,
    is_tv_mode: bool,
) -> Result<PlayResolution, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let (eff_cookie, used_vault) = resolve_effective_cookie(&platform, cookie.as_deref());
    if let Some(meta) = loaded_plugin_meta(lc, &platform) {
        check_plugin_policy(&meta, include_private, is_tv_mode)?;
        let rt = ensure_plugin_runtime(lc).map_err(AppError::from)?;
        let pid = meta.id.clone();
        return lc
            .runtime
            .spawn_blocking(move || {
                let res =
                    rt.fetch_play_resolution_with_cookie(&pid, &room_id, eff_cookie.as_deref());
                handle_auth_error(&pid, used_vault, res)
            })
            .await
            .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
            .map_err(AppError::from);
    }
    let (token, _guard) = register_request(lc, request_id.as_deref());
    let client = current_core_client(lc);
    run_cancellable(&token, async move {
        let res = client
            .fetch_play_resolution(
                &platform,
                &room_id,
                quality_id.as_deref(),
                eff_cookie.as_deref(),
            )
            .await;
        handle_auth_error(&platform, used_vault, res).map_err(AppError::from)
    })
    .await
}

pub async fn stream_session_open_async(
    request_id: Option<String>,
    platform: String,
    room_id: String,
    quality_id: Option<String>,
    cookie: Option<String>,
    include_private: bool,
    is_tv_mode: bool,
) -> Result<StreamSessionLease, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let (token, _guard) = register_request(lc, request_id.as_deref());
    let client = current_core_client(lc);
    let (eff_cookie, used_vault) = resolve_effective_cookie(&platform, cookie.as_deref());
    let norm = platform.trim().to_ascii_lowercase();
    if let Some(meta) = loaded_plugin_meta(lc, &norm) {
        check_plugin_policy(&meta, include_private, is_tv_mode)?;
        let rt = ensure_plugin_runtime(lc).map_err(AppError::from)?;
        let pid = meta.id.clone();
        let resolution = lc
            .runtime
            .spawn_blocking(move || {
                let res =
                    rt.fetch_play_resolution_with_cookie(&pid, &room_id, eff_cookie.as_deref());
                handle_auth_error(&pid, used_vault, res)
            })
            .await
            .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
            .map_err(AppError::from)?;
        return Ok(StreamSessionLease {
            handle_id: None,
            resolution,
            message_server_uri: None,
            keepalive_active: false,
        });
    }
    run_cancellable(&token, async move {
        match norm.as_str() {
            "niconico" => {
                let res = client
                    .open_niconico_seat(&room_id, eff_cookie.as_deref(), true)
                    .await;
                let handle =
                    handle_auth_error(&platform, used_vault, res).map_err(AppError::from)?;
                let resolution = handle
                    .play_resolution(quality_id.as_deref())
                    .map_err(AppError::from)?;
                let message_server_uri = handle.message_server_uri();
                let keepalive_active = handle.is_alive();
                let id = lc.next_session_id.fetch_add(1, Ordering::Relaxed);
                lc.keepalive_sessions
                    .lock()
                    .insert(id, KeepAliveSession::Niconico(handle));
                Ok(StreamSessionLease {
                    handle_id: Some(id),
                    resolution,
                    message_server_uri,
                    keepalive_active,
                })
            }
            "fc2live" => {
                let res = client
                    .open_fc2_control(&room_id, eff_cookie.as_deref())
                    .await;
                let handle =
                    handle_auth_error(&platform, used_vault, res).map_err(AppError::from)?;
                let resolution = handle
                    .play_resolution(quality_id.as_deref(), eff_cookie.as_deref().unwrap_or(""));
                let keepalive_active = handle.is_alive();
                let id = lc.next_session_id.fetch_add(1, Ordering::Relaxed);
                lc.keepalive_sessions
                    .lock()
                    .insert(id, KeepAliveSession::Fc2(handle));
                Ok(StreamSessionLease {
                    handle_id: Some(id),
                    resolution,
                    message_server_uri: None,
                    keepalive_active,
                })
            }
            _ => {
                let res = client
                    .fetch_play_resolution(
                        &platform,
                        &room_id,
                        quality_id.as_deref(),
                        eff_cookie.as_deref(),
                    )
                    .await;
                let resolution =
                    handle_auth_error(&platform, used_vault, res).map_err(AppError::from)?;
                Ok(StreamSessionLease {
                    handle_id: None,
                    resolution,
                    message_server_uri: None,
                    keepalive_active: false,
                })
            }
        }
    })
    .await
}

pub async fn danmaku_connect_live_async(
    request_id: Option<String>,
    platform: String,
    room_id: String,
    cookie: Option<String>,
    chat_cap: usize,
    priority_cap: usize,
    dedup_window: usize,
) -> Result<u64, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let (token, _guard) = register_request(lc, request_id.as_deref());
    let client = current_core_client(lc);
    let (eff_cookie, used_vault) = resolve_effective_cookie(&platform, cookie.as_deref());
    run_cancellable(&token, async move {
        let endpoint_res = client
            .fetch_danmaku_endpoint(&platform, &room_id, eff_cookie.as_deref())
            .await;
        let endpoint =
            handle_auth_error(&platform, used_vault, endpoint_res).map_err(AppError::from)?;
        let parent_cancel = lc.foreground_token.lock().clone();
        let handle = LiveDanmakuHandle::spawn_with_proxy(
            endpoint,
            current_proxy_config(lc),
            parent_cancel,
            chat_cap,
            priority_cap,
            dedup_window,
            lc.runtime.handle(),
        )
        .map_err(AppError::from)?;
        let id = lc.next_session_id.fetch_add(1, Ordering::Relaxed);
        lc.live_danmaku_sessions.lock().insert(id, handle);
        Ok(id)
    })
    .await
}

/// Bounded-concurrency, cancellable batch live-status check emitting
/// `AppEvent::LiveStatusDelta` and `AppEvent::TaskProgress` updates per room.
pub async fn check_live_batch_async(
    request_id: Option<String>,
    targets: Vec<FollowRef>,
    max_concurrency: usize,
) -> Result<Vec<LiveStatusSnapshot>, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let (token, _guard) = register_request(lc, request_id.as_deref());
    let total = targets.len();
    let task_id = request_id
        .clone()
        .unwrap_or_else(|| "check_live_batch".to_string());
    if total == 0 {
        emit_event(
            lc,
            AppEvent::TaskProgress(ProgressEvent {
                task_id,
                stage: "completed".to_string(),
                current: 0,
                total: 0,
                message: "无可探活房间".to_string(),
                done: true,
            }),
        );
        return Ok(Vec::new());
    }

    let client = current_core_client(lc);
    let sem = Arc::new(Semaphore::new(max_concurrency.clamp(1, 16)));
    let mut join_set = tokio::task::JoinSet::new();

    for target in targets {
        let sem_c = Arc::clone(&sem);
        let client_c = Arc::clone(&client);
        let tok_c = token.clone();
        let (eff_cookie, used_vault) = resolve_effective_cookie(&target.platform_id, None);
        join_set.spawn(async move {
            let permit = tokio::select! {
                _ = tok_c.cancelled() => return None,
                p = sem_c.acquire_owned() => p.ok()?,
            };
            let _permit = permit;
            if tok_c.is_cancelled() {
                return None;
            }
            let res = tokio::select! {
                _ = tok_c.cancelled() => return None,
                r = client_c.fetch_room_detail(
                    &target.platform_id,
                    &target.room_id,
                    eff_cookie.as_deref(),
                ) => r,
            };
            let checked_at_ms = now_epoch_ms();
            let snap = match handle_auth_error(&target.platform_id, used_vault, res) {
                Ok(room) => {
                    let viewer_count = room
                        .metadata
                        .get("viewer_count")
                        .or_else(|| room.metadata.get("online"))
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(0);
                    LiveStatusSnapshot {
                        platform_id: target.platform_id,
                        room_id: target.room_id,
                        is_live: room.is_live,
                        title: room.title,
                        creator_name: room.creator_name,
                        viewer_count,
                        cover_url: room.cover_url.filter(|s| !s.is_empty()),
                        checked_at_ms,
                        error: None,
                    }
                }
                Err(e) => LiveStatusSnapshot {
                    platform_id: target.platform_id,
                    room_id: target.room_id,
                    is_live: false,
                    title: String::new(),
                    creator_name: String::new(),
                    viewer_count: 0,
                    cover_url: None,
                    checked_at_ms,
                    error: Some(AppError::from(e)),
                },
            };
            Some(snap)
        });
    }

    let mut results = Vec::with_capacity(total);
    let mut completed = 0usize;
    while let Some(joined) = tokio::select! {
        _ = token.cancelled() => {
            join_set.abort_all();
            return Err(AppError::Cancelled("batch live check cancelled".to_string()));
        }
        next = join_set.join_next() => next,
    } {
        if let Ok(Some(snap)) = joined {
            completed += 1;
            if snap.error.is_none() {
                emit_event(
                    lc,
                    AppEvent::LiveStatusDelta {
                        platform_id: snap.platform_id.clone(),
                        room_id: snap.room_id.clone(),
                        is_live: snap.is_live,
                        title: snap.title.clone(),
                        creator_name: snap.creator_name.clone(),
                        cover_url: snap.cover_url.clone(),
                        viewer_count: snap.viewer_count,
                        checked_at_ms: snap.checked_at_ms,
                    },
                );
            }
            emit_event(
                lc,
                AppEvent::TaskProgress(ProgressEvent {
                    task_id: task_id.clone(),
                    stage: "probing".to_string(),
                    current: completed,
                    total,
                    message: format!("已探活 {completed}/{total}"),
                    done: false,
                }),
            );
            results.push(snap);
        }
    }

    emit_event(
        lc,
        AppEvent::TaskProgress(ProgressEvent {
            task_id,
            stage: "completed".to_string(),
            current: completed,
            total,
            message: format!("探活完成：{completed}/{total}"),
            done: true,
        }),
    );
    Ok(results)
}

/// Fetches a remote M3U/M3U8 playlist under `OutboundPolicy::StrictSsrf` with
/// optional ETag conditional GET (`If-None-Match`) and off-thread parsing.
pub async fn fetch_iptv_m3u_async(
    request_id: Option<String>,
    url: String,
    etag: Option<String>,
    policy: ContentFilterPolicy,
    is_tv_mode: bool,
) -> Result<IptvFetchResult, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let (token, _guard) = register_request(lc, request_id.as_deref());
    let client = current_iptv_client(lc);
    run_cancellable(&token, async move {
        let mut headers = HashMap::new();
        if let Some(tag) = etag.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            headers.insert("If-None-Match".to_string(), tag);
        }
        let resp = client
            .send_request_full(
                Method::GET,
                &url,
                &headers,
                None,
                "iptv",
                NetworkMode::Direct,
            )
            .await
            .map_err(|e| match e {
                prism_net::tls_client::TlsClientError::SecurityPolicy(m) => {
                    AppError::SecurityPolicy(m)
                }
                other => AppError::Network(other.to_string()),
            })?;
        if resp.status == 304 {
            return Ok(IptvFetchResult {
                not_modified: true,
                etag: resp.headers.get("etag").cloned(),
                channels: Vec::new(),
                epg_urls: Vec::new(),
            });
        }
        if !(200..300).contains(&resp.status) {
            return Err(AppError::Network(format!("HTTP {}", resp.status)));
        }
        let next_etag = resp.headers.get("etag").cloned();
        let body_bytes = resp.body;
        let (channels, epg_urls) = lc
            .runtime
            .spawn_blocking(move || {
                let text = String::from_utf8_lossy(&body_bytes);
                let parsed = parse_m3u_playlist(&text);
                (
                    filter_channels(parsed.channels, &policy, is_tv_mode),
                    parsed.epg_urls,
                )
            })
            .await
            .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?;
        Ok(IptvFetchResult {
            not_modified: false,
            etag: next_etag,
            channels,
            epg_urls,
        })
    })
    .await
}

/// Fetches a remote XMLTV (`.xml` or `.xml.gz`) EPG document under `OutboundPolicy::StrictSsrf`
/// and resolves `(now, next)` programmes for each requested `channel_id` at `now_key` (`YYYYMMDDHHMMSS`).
pub async fn fetch_iptv_epg_async(
    request_id: Option<String>,
    url: String,
    channel_ids: Vec<String>,
    now_key: u64,
) -> Result<Vec<EpgNowNextEntry>, AppError> {
    use std::io::Read;

    const MAX_XMLTV_DECOMPRESSED_BYTES: usize = 32 * 1024 * 1024;
    let lc = lifecycle().map_err(AppError::from)?;
    let (token, _guard) = register_request(lc, request_id.as_deref());
    let client = current_iptv_client(lc);
    run_cancellable(&token, async move {
        let resp = client
            .send_request_full(
                Method::GET,
                &url,
                &HashMap::new(),
                None,
                "iptv_epg",
                NetworkMode::Direct,
            )
            .await
            .map_err(|e| match e {
                prism_net::tls_client::TlsClientError::SecurityPolicy(m) => {
                    AppError::SecurityPolicy(m)
                }
                other => AppError::Network(other.to_string()),
            })?;
        if !(200..300).contains(&resp.status) {
            return Err(AppError::Network(format!("EPG HTTP {}", resp.status)));
        }
        let raw_bytes = resp.body;
        lc.runtime
            .spawn_blocking(move || {
                let xml_bytes: Vec<u8> =
                    if raw_bytes.len() >= 2 && raw_bytes[0] == 0x1f && raw_bytes[1] == 0x8b {
                        let decoder = flate2::read::GzDecoder::new(raw_bytes.as_ref());
                        let mut out = Vec::new();
                        decoder
                            .take((MAX_XMLTV_DECOMPRESSED_BYTES + 1) as u64)
                            .read_to_end(&mut out)
                            .map_err(|e| AppError::Io(format!("invalid gzipped XMLTV: {e}")))?;
                        if out.len() > MAX_XMLTV_DECOMPRESSED_BYTES {
                            return Err(AppError::Validation(
                                "XMLTV decompressed size exceeds 32 MiB limit".to_string(),
                            ));
                        }
                        out
                    } else {
                        if raw_bytes.len() > MAX_XMLTV_DECOMPRESSED_BYTES {
                            return Err(AppError::Validation(
                                "XMLTV size exceeds 32 MiB limit".to_string(),
                            ));
                        }
                        raw_bytes.to_vec()
                    };
                let xml_text = String::from_utf8_lossy(&xml_bytes);
                let index = parse_xmltv(&xml_text);
                let mut entries = Vec::with_capacity(channel_ids.len());
                let mut seen = std::collections::HashSet::new();
                for cid in channel_ids {
                    let clean = cid.trim().to_string();
                    if clean.is_empty() || !seen.insert(clean.to_ascii_lowercase()) {
                        continue;
                    }
                    let (now_p, next_p) = index.now_and_next(&clean, now_key);
                    if now_p.is_some() || next_p.is_some() {
                        entries.push(EpgNowNextEntry {
                            channel_id: clean,
                            now: now_p.cloned(),
                            next: next_p.cloned(),
                        });
                    }
                }
                Ok(entries)
            })
            .await
            .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
    })
    .await
}

/// Bounded-concurrency multi-platform live room search aggregating rooms across Tier-1 platforms
/// and enabled QuickJS-NG plugins with unified cancellation.
pub async fn search_all_platforms_async(
    request_id: Option<String>,
    keyword: String,
    platforms: Vec<String>,
    page: u32,
    include_nsfw: bool,
    max_concurrency: usize,
) -> Result<LiveRoomPage, AppError> {
    let trimmed = keyword.trim().to_string();
    if trimmed.is_empty() {
        return Ok(LiveRoomPage {
            rooms: Vec::new(),
            has_more: false,
        });
    }
    let lc = lifecycle().map_err(AppError::from)?;
    let (token, _guard) = register_request(lc, request_id.as_deref());
    let target_platforms: Vec<String> = if platforms.is_empty() {
        vec![
            "bilibili".to_string(),
            "douyu".to_string(),
            "huya".to_string(),
            "douyin".to_string(),
            "twitch".to_string(),
            "youtube".to_string(),
        ]
    } else {
        platforms
    };
    let sem = Arc::new(Semaphore::new(max_concurrency.clamp(1, 8)));
    let client = current_core_client(lc);
    let mut join_set = tokio::task::JoinSet::new();

    for (order_idx, raw_pid) in target_platforms.into_iter().enumerate() {
        let pid = raw_pid.trim().to_ascii_lowercase();
        if pid.is_empty() {
            continue;
        }
        let sem_c = Arc::clone(&sem);
        let client_c = Arc::clone(&client);
        let tok_c = token.clone();
        let kw = trimmed.clone();
        let (eff_cookie, _) = resolve_effective_cookie(&pid, None);
        let plugin_meta = loaded_plugin_meta(lc, &pid);
        join_set.spawn(async move {
            let permit = tokio::select! {
                _ = tok_c.cancelled() => return None,
                p = sem_c.acquire_owned() => p.ok()?,
            };
            let _permit = permit;
            if tok_c.is_cancelled() {
                return None;
            }
            if let Some(meta) = plugin_meta {
                if check_plugin_policy(&meta, include_nsfw, false).is_err() {
                    return None;
                }
                let Ok(lc_inner) = lifecycle() else {
                    return None;
                };
                let Ok(rt) = ensure_plugin_runtime(lc_inner) else {
                    return None;
                };
                let plugin_id = meta.id.clone();
                let res = lc_inner
                    .runtime
                    .spawn_blocking(move || {
                        rt.search_rooms_with_cookie(
                            &plugin_id,
                            &kw,
                            page.max(1),
                            eff_cookie.as_deref(),
                        )
                    })
                    .await
                    .ok()
                    .and_then(Result::ok);
                return res.map(|pg| (order_idx, pg));
            }
            let res = tokio::select! {
                _ = tok_c.cancelled() => return None,
                r = client_c.search_rooms_with_context(
                    &pid,
                    &kw,
                    page.max(1),
                    include_nsfw,
                    eff_cookie.as_deref(),
                ) => r.ok(),
            };
            res.map(|pg| (order_idx, pg))
        });
    }

    let mut per_platform: Vec<(usize, LiveRoomPage)> = Vec::new();
    while let Some(joined) = tokio::select! {
        _ = token.cancelled() => {
            join_set.abort_all();
            return Err(AppError::Cancelled("multi-platform search cancelled".to_string()));
        }
        next = join_set.join_next() => next,
    } {
        if let Ok(Some(pair)) = joined {
            per_platform.push(pair);
        }
    }
    per_platform.sort_by_key(|(idx, _)| *idx);

    // Round-robin interleave results across platforms so no single platform dominates the top fold
    let any_has_more = per_platform.iter().any(|(_, pg)| pg.has_more);
    let max_len = per_platform
        .iter()
        .map(|(_, pg)| pg.rooms.len())
        .max()
        .unwrap_or(0);
    let mut rooms = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for i in 0..max_len {
        for (_, pg) in &per_platform {
            if let Some(r) = pg.rooms.get(i) {
                let key = format!("{}:{}", r.platform_id, r.room_id);
                if seen.insert(key) {
                    rooms.push(r.clone());
                }
            }
        }
    }
    Ok(LiveRoomPage {
        rooms,
        has_more: any_has_more,
    })
}

/// Cancellable off-thread QuickJS-NG plugin probe returning structured `AppError`.
#[allow(clippy::too_many_arguments)]
pub async fn plugin_probe_async(
    request_id: Option<String>,
    manifest_json: String,
    script_bytes: Vec<u8>,
    room_id: String,
    trusted_pubkeys_hex: Vec<String>,
    allow_unsigned_local_dev: bool,
    policy: ContentFilterPolicy,
    is_tv_mode: bool,
) -> Result<String, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let (token, _guard) = register_request(lc, request_id.as_deref());
    run_cancellable(&token, async move {
        lc.runtime
            .spawn_blocking(move || {
                plugin_probe_json(
                    &manifest_json,
                    &script_bytes,
                    &room_id,
                    trusted_pubkeys_hex,
                    allow_unsigned_local_dev,
                    &policy,
                    is_tv_mode,
                )
            })
            .await
            .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
            .map_err(AppError::from)
    })
    .await
}

// ---------------------------------------------------------------------------
// Sites, Spaces, IPTV, Scene Presets & Plugins FFI
// ---------------------------------------------------------------------------

async fn tcp_probe_ms(host: &str, port: u16, timeout_ms: u64) -> Option<u32> {
    let addr = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let start = std::time::Instant::now();
    let fut = tokio::net::TcpStream::connect(&addr);
    match tokio::time::timeout(Duration::from_millis(timeout_ms), fut).await {
        Ok(Ok(_stream)) => {
            let ms = u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX);
            Some(ms.max(1))
        }
        _ => None,
    }
}

/// Resolves `host:port` through `prism_net::ssrf::resolve_and_validate_host` and dials
/// the validated `SocketAddr` directly so DNS rebinding and private/metadata IPs are blocked.
async fn tcp_probe_safe_ms(
    host: &str,
    port: u16,
    timeout_ms: u64,
    policy: OutboundPolicy,
) -> Option<u32> {
    let budget = Duration::from_millis(timeout_ms);
    let start = std::time::Instant::now();
    let addrs = tokio::time::timeout(
        budget,
        prism_net::resolve_and_validate_host(host, port, policy),
    )
    .await
    .ok()?
    .ok()?;
    let target = *addrs.first()?;
    let remaining = budget.saturating_sub(start.elapsed());
    if remaining.is_zero() {
        return None;
    }
    match tokio::time::timeout(remaining, tokio::net::TcpStream::connect(target)).await {
        Ok(Ok(_stream)) => {
            let ms = u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX);
            Some(ms.max(1))
        }
        _ => None,
    }
}

/// Fetches a remote proxy subscription URL through the configured `StrictSsrf`
/// Rust TLS client (honoring active proxy routing & cancellation) and parses nodes.
pub async fn fetch_proxy_subscription_async(
    request_id: Option<String>,
    url: String,
) -> Result<Vec<ProxySubscriptionNode>, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let (token, _guard) = register_request(lc, request_id.as_deref());
    let client = current_iptv_client(lc);
    run_cancellable(&token, async move {
        let resp = client
            .send_request_full(
                Method::GET,
                url.trim(),
                &HashMap::new(),
                None,
                "subscription",
                NetworkMode::ProxyRecommended,
            )
            .await
            .map_err(|e| match e {
                prism_net::tls_client::TlsClientError::SecurityPolicy(m) => {
                    AppError::SecurityPolicy(m)
                }
                other => AppError::Network(other.to_string()),
            })?;
        if !(200..300).contains(&resp.status) {
            return Err(AppError::Network(format!(
                "subscription HTTP {}",
                resp.status
            )));
        }
        let body = String::from_utf8(resp.body.to_vec())
            .map_err(|e| AppError::Validation(format!("subscription not valid UTF-8: {e}")))?;
        Ok(parse_proxy_subscription(&body))
    })
    .await
}

/// Concurrently probes well-known local proxy client ports on `127.0.0.1`
/// (`v2rayNG`, `Clash/Mihomo`, `sing-box`) and optional Clash controller API ports.
pub async fn probe_local_proxies_async() -> Result<Vec<LocalProxyCandidate>, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    let candidates: &[(&str, &str, u16, Option<u16>)] = &[
        ("v2rayNG / v2rayN (SOCKS5)", "socks5", 10808, None),
        ("v2rayNG / v2rayN (HTTP)", "http", 10809, None),
        ("Clash / Mihomo (Mixed)", "http", 7897, Some(9097)),
        ("Clash / Mihomo (HTTP)", "http", 7890, Some(9090)),
        ("Clash (SOCKS5)", "socks5", 7891, Some(9090)),
        ("sing-box (Mixed)", "http", 2080, None),
    ];
    let mut handles = Vec::with_capacity(candidates.len());
    for &(name, scheme, port, api_port) in candidates {
        handles.push(lc.runtime.spawn(async move {
            let rtt_ms = tcp_probe_ms("127.0.0.1", port, 350).await?;
            let clash_api_url = if let Some(ap) = api_port {
                if tcp_probe_ms("127.0.0.1", ap, 200).await.is_some() {
                    Some(format!("http://127.0.0.1:{ap}"))
                } else {
                    None
                }
            } else {
                None
            };
            Some(LocalProxyCandidate {
                name: name.to_string(),
                scheme: scheme.to_string(),
                host: "127.0.0.1".to_string(),
                port,
                proxy_url: format!("{scheme}://127.0.0.1:{port}"),
                rtt_ms,
                clash_api_url,
            })
        }));
    }
    let mut found = Vec::new();
    for h in handles {
        if let Ok(Some(item)) = h.await {
            found.push(item);
        }
    }
    found.sort_by_key(|c| (c.rtt_ms, c.port));
    Ok(found)
}

fn decode_lenient_base64(input: &str) -> Option<String> {
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
    use base64::Engine;

    let compact: String = input.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if compact.len() < 8 {
        return None;
    }
    for engine in [STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD] {
        if let Ok(bytes) = engine.decode(&compact) {
            if let Ok(text) = String::from_utf8(bytes) {
                return Some(text);
            }
        }
    }
    None
}

fn percent_decode_simple(raw: &str) -> String {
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

fn split_host_port_lenient(authority: &str) -> Option<(String, u16)> {
    let host_part = authority.rsplit('@').next().unwrap_or(authority);
    let clean = host_part.split(['/', '?', '#']).next().unwrap_or(host_part);
    if let Some(after) = clean.strip_prefix('[') {
        let (h, rest) = after.split_once(']')?;
        let port_str = rest.strip_prefix(':')?;
        let port = port_str.parse::<u16>().ok()?;
        if !h.is_empty() && port > 0 {
            return Some((h.to_string(), port));
        }
        return None;
    }
    let (h, p) = clean.rsplit_once(':')?;
    let port = p.parse::<u16>().ok()?;
    let host = h.trim();
    if !host.is_empty() && port > 0 {
        Some((host.to_string(), port))
    } else {
        None
    }
}

fn parse_uri_node(line: &str) -> Option<ProxySubscriptionNode> {
    let trimmed = line.trim();
    let (scheme_raw, rest) = trimmed.split_once("://")?;
    let protocol = scheme_raw.to_ascii_lowercase();
    if let Some(b64_body) = (protocol == "vmess").then_some(rest) {
        let (payload, frag) = match b64_body.split_once('#') {
            Some((p, f)) => (p, Some(f)),
            None => (b64_body, None),
        };
        if let Some(decoded) = decode_lenient_base64(payload) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&decoded) {
                let host = v
                    .get("add")
                    .and_then(|x| x.as_str())
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                let port = v
                    .get("port")
                    .and_then(|x| {
                        x.as_u64()
                            .or_else(|| x.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
                    })
                    .and_then(|p| u16::try_from(p).ok())
                    .unwrap_or(0);
                if !host.is_empty() && port > 0 {
                    let name = v
                        .get("ps")
                        .and_then(|x| x.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .or_else(|| frag.map(percent_decode_simple))
                        .unwrap_or_else(|| format!("{host}:{port}"));
                    return Some(ProxySubscriptionNode {
                        name,
                        protocol: "vmess".to_string(),
                        host,
                        port,
                        raw_uri: trimmed.to_string(),
                        rtt_ms: None,
                    });
                }
            }
        }
    }

    if !matches!(
        protocol.as_str(),
        "vless" | "trojan" | "ss" | "hy2" | "hysteria2" | "socks5" | "socks" | "http" | "https"
    ) {
        return None;
    }

    let (without_frag, frag) = match rest.split_once('#') {
        Some((b, f)) => (b, Some(percent_decode_simple(f))),
        None => (rest, None),
    };
    let hp = if protocol == "ss" && !without_frag.contains('@') {
        let decoded =
            decode_lenient_base64(without_frag.split('?').next().unwrap_or(without_frag))?;
        split_host_port_lenient(&decoded)?
    } else {
        split_host_port_lenient(without_frag)?
    };
    let name = frag
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{}:{}", hp.0, hp.1));
    let canonical_proto = if protocol == "hysteria2" {
        "hy2".to_string()
    } else {
        protocol
    };
    Some(ProxySubscriptionNode {
        name,
        protocol: canonical_proto,
        host: hp.0,
        port: hp.1,
        raw_uri: trimmed.to_string(),
        rtt_ms: None,
    })
}

fn parse_singbox_outbounds(text: &str) -> Vec<ProxySubscriptionNode> {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let Some(outbounds) = root.get("outbounds").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in outbounds {
        let Some(host) = item
            .get("server")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(port) = item
            .get("server_port")
            .and_then(|v| v.as_u64())
            .and_then(|p| u16::try_from(p).ok())
            .filter(|&p| p > 0)
        else {
            continue;
        };
        let proto = item
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("proxy")
            .trim()
            .to_ascii_lowercase();
        let name = item
            .get("tag")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(host)
            .to_string();
        out.push(ProxySubscriptionNode {
            name: name.clone(),
            protocol: proto.clone(),
            host: host.to_string(),
            port,
            raw_uri: format!("{proto}://{host}:{port}#{name}"),
            rtt_ms: None,
        });
    }
    out
}

fn yaml_unquote(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        t[1..t.len() - 1].trim().to_string()
    } else {
        t.to_string()
    }
}

fn extract_yaml_field(block: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}:");
    // Handle inline flow mapping `{ name: ..., server: ..., port: ... }`
    let inner = block
        .trim()
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'));
    if let Some(flow) = inner {
        for part in flow.split(',') {
            let p = part.trim();
            if let Some(val) = p.strip_prefix(&prefix) {
                let unq = yaml_unquote(val);
                if !unq.is_empty() {
                    return Some(unq);
                }
            }
        }
        return None;
    }
    for line in block.lines() {
        let t = line.trim().trim_start_matches('-').trim();
        if let Some(val) = t.strip_prefix(&prefix) {
            let unq = yaml_unquote(val);
            if !unq.is_empty() {
                return Some(unq);
            }
        }
    }
    None
}

fn parse_clash_yaml_proxies(text: &str) -> Vec<ProxySubscriptionNode> {
    let mut in_proxies = false;
    let mut blocks: Vec<String> = Vec::new();
    let mut current = String::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if indent == 0 && trimmed.starts_with("proxies:") {
            in_proxies = true;
            continue;
        }
        if in_proxies && indent == 0 && !trimmed.starts_with('-') {
            break;
        }
        if !in_proxies {
            continue;
        }
        if let Some(item_start) = trimmed.strip_prefix('-') {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
            current.push_str(item_start.trim());
            current.push('\n');
        } else {
            current.push_str(trimmed);
            current.push('\n');
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }

    let mut nodes = Vec::new();
    for block in blocks {
        let Some(host) = extract_yaml_field(&block, "server") else {
            continue;
        };
        let Some(port) = extract_yaml_field(&block, "port")
            .and_then(|s| s.parse::<u16>().ok())
            .filter(|&p| p > 0)
        else {
            continue;
        };
        let protocol = extract_yaml_field(&block, "type")
            .unwrap_or_else(|| "proxy".to_string())
            .to_ascii_lowercase();
        let name = extract_yaml_field(&block, "name").unwrap_or_else(|| format!("{host}:{port}"));
        nodes.push(ProxySubscriptionNode {
            name: name.clone(),
            protocol: protocol.clone(),
            host: host.clone(),
            port,
            raw_uri: format!("{protocol}://{host}:{port}#{name}"),
            rtt_ms: None,
        });
    }
    nodes
}

/// Tolerantly parses Base64 URI lists, plain URI lines, Clash/Mihomo YAML, and sing-box JSON
/// subscriptions into deduplicated `ProxySubscriptionNode` records (capped at 256 nodes).
pub fn parse_proxy_subscription(raw: &str) -> Vec<ProxySubscriptionNode> {
    let cleaned = raw.trim().trim_start_matches('\u{feff}');
    if cleaned.is_empty() {
        return Vec::new();
    }
    let decoded_storage;
    let body = if !cleaned.contains("://")
        && !cleaned.contains("proxies:")
        && !cleaned.contains("\"outbounds\"")
    {
        if let Some(dec) = decode_lenient_base64(cleaned) {
            decoded_storage = dec;
            decoded_storage.as_str()
        } else {
            cleaned
        }
    } else {
        cleaned
    };

    let mut raw_nodes = if body.trim_start().starts_with('{') && body.contains("\"outbounds\"") {
        parse_singbox_outbounds(body)
    } else if body.contains("proxies:") {
        parse_clash_yaml_proxies(body)
    } else {
        body.lines().filter_map(parse_uri_node).collect()
    };

    let mut seen = std::collections::HashSet::new();
    raw_nodes.retain(|n| {
        if n.host.is_empty() || n.port == 0 {
            return false;
        }
        seen.insert((n.protocol.clone(), n.host.to_ascii_lowercase(), n.port))
    });
    raw_nodes.truncate(256);
    raw_nodes
}

/// Concurrently measures TCP connect RTT for parsed proxy subscription nodes.
pub async fn probe_proxy_nodes_async(
    nodes: Vec<ProxySubscriptionNode>,
    timeout_ms: u64,
) -> Result<Vec<ProxySubscriptionNode>, AppError> {
    let _ = lifecycle().map_err(AppError::from)?;
    let bounded_timeout = timeout_ms.clamp(250, 5000);
    let sem = Arc::new(Semaphore::new(16));
    let mut join_set = tokio::task::JoinSet::new();

    for mut node in nodes {
        let sem_c = Arc::clone(&sem);
        join_set.spawn(async move {
            let Ok(_permit) = sem_c.acquire_owned().await else {
                node.rtt_ms = None;
                return node;
            };
            node.rtt_ms = tcp_probe_safe_ms(
                &node.host,
                node.port,
                bounded_timeout,
                OutboundPolicy::StrictSsrf,
            )
            .await;
            node
        });
    }

    let mut results = Vec::new();
    while let Some(res) = join_set.join_next().await {
        if let Ok(n) = res {
            results.push(n);
        }
    }
    results.sort_by_key(|n| match n.rtt_ms {
        Some(ms) => (0u8, ms),
        None => (1u8, u32::MAX),
    });
    Ok(results)
}

pub fn list_default_spaces() -> Vec<SpaceCollection> {
    prism_store::default_spaces()
}

pub fn list_tier1_platforms() -> Vec<(String, String)> {
    SiteRegistry::with_builtin_tier1()
        .list_platforms()
        .into_iter()
        .map(|(id, name)| (id.to_string(), name.to_string()))
        .collect()
}

fn parse_plugin_url_parts(url_str: &str) -> Option<(String, String)> {
    let rest = url_str
        .strip_prefix("https://")
        .or_else(|| url_str.strip_prefix("http://"))?;
    let (authority, tail) = match rest.find(['/', '?', '#']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(after_bracket) = host_port.strip_prefix('[') {
        after_bracket.split(']').next()?
    } else {
        host_port.split(':').next()?
    }
    .trim()
    .to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let without_frag = tail.split('#').next().unwrap_or(tail);
    let (path, query) = match without_frag.split_once('?') {
        Some((p, q)) => (p, q),
        None => (without_frag, ""),
    };
    let segments: Vec<&str> = path
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let room_id = if let Some(first) = segments.first() {
        let lower = first.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "live" | "room" | "r" | "in" | "b" | "channel"
        ) {
            segments.get(1).copied().or(Some(*first))
        } else {
            Some(*first)
        }
        .map(ToString::to_string)
    } else {
        query.split('&').find_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            let key = k.trim();
            let val = v.trim();
            if (key == "id" || key == "room_id") && !val.is_empty() {
                Some(val.to_string())
            } else {
                None
            }
        })
    }?;
    Some((host, room_id))
}

fn resolve_plugin_url(raw: &str) -> Option<ResolvedTarget> {
    let url_token = raw
        .split_whitespace()
        .find(|t| t.starts_with("https://") || t.starts_with("http://"))?;
    let (host, room_id) = parse_plugin_url_parts(url_token)?;
    let lc = lifecycle().ok()?;
    let plugins = lc.loaded_plugins.read();
    let matched = plugins.values().find(|plugin| {
        plugin.manifest.allowed_hosts.iter().any(|raw_allowed| {
            let allowed = raw_allowed
                .trim()
                .trim_start_matches("*.")
                .to_ascii_lowercase();
            !allowed.is_empty() && (host == allowed || host.ends_with(&format!(".{allowed}")))
        })
    })?;
    Some(ResolvedTarget {
        display_name: matched.manifest.name.clone(),
        platform_id: matched.manifest.id.clone(),
        room_id,
    })
}

pub fn resolve_live_input(raw: &str) -> PrismResult<ResolvedTarget> {
    if let Ok(target) = SiteRegistry::with_builtin_tier1().resolve_input(raw) {
        return Ok(target);
    }
    if let Some((prefix, rest)) = raw.trim().split_once(':') {
        let pid = prefix.trim().to_ascii_lowercase();
        let rid = rest.trim();
        if !pid.is_empty() && !rid.is_empty() {
            if let Ok(lc) = lifecycle() {
                if lc.loaded_plugins.read().contains_key(&pid) {
                    return Ok(ResolvedTarget {
                        display_name: pid.clone(),
                        platform_id: pid,
                        room_id: rid.to_string(),
                    });
                }
            }
        }
    }
    if let Some(target) = resolve_plugin_url(raw) {
        return Ok(target);
    }
    Err(PrismError::InvalidArgument(format!(
        "unrecognized live link or room id: {raw}"
    )))
}

pub fn list_spaces_filtered(
    db_path: Option<&str>,
    policy: &ContentFilterPolicy,
    is_tv_mode: bool,
) -> PrismResult<Vec<SpaceCollection>> {
    let store = match db_path {
        Some(path) => PrismStore::open(path)?,
        None => PrismStore::open_in_memory()?,
    };
    store.list_spaces(policy, is_tv_mode)
}

pub fn parse_m3u_filtered(
    content: &str,
    policy: &ContentFilterPolicy,
    is_tv_mode: bool,
) -> Vec<IptvChannel> {
    filter_channels(parse_m3u_playlist(content).channels, policy, is_tv_mode)
}

pub fn parse_m3u_playlist_filtered(
    content: &str,
    policy: &ContentFilterPolicy,
    is_tv_mode: bool,
) -> ParsedM3uPlaylist {
    let parsed = parse_m3u_playlist(content);
    ParsedM3uPlaylist {
        channels: filter_channels(parsed.channels, policy, is_tv_mode),
        epg_urls: parsed.epg_urls,
    }
}

pub async fn store_export_backup_bundle_async(
    db_path: Option<String>,
    policy: ContentFilterPolicy,
    is_tv_mode: bool,
    client_preferences: Option<serde_json::Value>,
) -> Result<String, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || {
            open_store_opt(db_path)?.export_backup_bundle_json(
                &policy,
                is_tv_mode,
                client_preferences,
            )
        })
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

pub async fn store_import_backup_bundle_async(
    db_path: Option<String>,
    raw_json: String,
    policy: ContentFilterPolicy,
    is_tv_mode: bool,
) -> Result<BackupImportSummary, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime
        .spawn_blocking(move || {
            open_store_opt(db_path)?.import_backup_bundle_json(&raw_json, &policy, is_tv_mode)
        })
        .await
        .map_err(|e| AppError::Io(format!("blocking task failed: {e}")))?
        .map_err(AppError::from)
}

/// Parses an XMLTV EPG feed and resolves the currently airing (`now`) and upcoming (`next`)
/// programmes for the given `channel_id` at `now_key_yyyymmddhhmmss` (`YYYYMMDDHHMMSS`).
pub fn parse_xmltv_now_next(
    xml: &str,
    channel_id: &str,
    now_key_yyyymmddhhmmss: u64,
) -> (Option<EpgProgramme>, Option<EpgProgramme>) {
    let index = parse_xmltv(xml);
    let (now, next) = index.now_and_next(channel_id, now_key_yyyymmddhhmmss);
    (now.cloned(), next.cloned())
}

/// Imports a legacy PureLive / PrismLive v5 follows JSON backup into SQLite WAL storage
/// (or an in-memory database when `db_path` is `None` for validation/preview).
pub fn import_v5_follows_json(
    db_path: Option<&str>,
    json_payload: &str,
) -> PrismResult<ImportReport> {
    let store = match db_path {
        Some(path) => PrismStore::open(path)?,
        None => PrismStore::open_in_memory()?,
    };
    store_import_v5(&store, json_payload)
}

pub fn resolve_scene_preset_json(
    category: &str,
    tags: &[String],
    aspect: AspectProfile,
) -> PrismResult<String> {
    let domain = DomainClassifier::classify(category, tags);
    let preset = ScenePreset::for_domain(&domain, aspect);
    serde_json::to_string(&serde_json::json!({
        "domain": domain,
        "preset": preset,
    }))
    .map_err(|e| PrismError::InvalidArgument(e.to_string()))
}

pub fn decode_danmaku_packet(platform: &str, packet: &[u8]) -> PrismResult<Vec<DanmakuEvent>> {
    decode_raw_packet(platform, packet)
}

pub fn verify_plugin_manifest_json(
    manifest_json: &str,
    script_bytes: &[u8],
    trusted_pubkeys_hex: Vec<String>,
    allow_unsigned_local_dev: bool,
    policy: &ContentFilterPolicy,
    is_tv_mode: bool,
) -> PrismResult<PluginManifest> {
    let manifest: PluginManifest =
        serde_json::from_str(manifest_json).map_err(|e| PrismError::Parse {
            platform: "plugin".to_string(),
            message: format!("invalid manifest json: {e}"),
        })?;
    let verified = verify_plugin_bundle(
        manifest,
        script_bytes,
        &PluginVerifyOptions {
            trusted_pubkeys_hex,
            allow_unsigned_local_dev,
        },
        policy,
        is_tv_mode,
    )?;
    Ok(verified.manifest)
}

/// Verifies a plugin bundle and executes `getRoomInfo` + `getPlayResolution` inside an
/// isolated QuickJS-NG sandbox with `OutboundPolicy::StrictSsrf` enabled.
pub fn plugin_probe_json(
    manifest_json: &str,
    script_bytes: &[u8],
    room_id: &str,
    trusted_pubkeys_hex: Vec<String>,
    allow_unsigned_local_dev: bool,
    policy: &ContentFilterPolicy,
    is_tv_mode: bool,
) -> PrismResult<String> {
    let manifest: PluginManifest =
        serde_json::from_str(manifest_json).map_err(|e| PrismError::Parse {
            platform: "plugin".to_string(),
            message: format!("invalid manifest json: {e}"),
        })?;
    let verified = verify_plugin_bundle(
        manifest,
        script_bytes,
        &PluginVerifyOptions {
            trusted_pubkeys_hex,
            allow_unsigned_local_dev,
        },
        policy,
        is_tv_mode,
    )?;
    let plugin_id = verified.manifest.id.clone();
    let is_unsigned = verified.is_locally_unsigned;
    let manifest_out = verified.manifest.clone();

    let lc = lifecycle()?;
    let http = Arc::new(StealthTlsClient::new(ProxyConfig {
        outbound_policy: OutboundPolicy::StrictSsrf,
        ..ProxyConfig::default()
    })?);
    let runtime =
        JsPluginRuntime::spawn(http, lc.runtime.handle().clone(), JsPluginLimits::default())?;
    runtime.register(verified)?;

    // Auto-inject domain-scoped vault cookies inside Rust only (never exposed to JS).
    let (eff_cookie, _) = resolve_effective_cookie(&plugin_id, None);
    let room = runtime.fetch_room_info_with_cookie(&plugin_id, room_id, eff_cookie.as_deref())?;
    let (play, play_error) =
        match runtime.fetch_play_resolution_with_cookie(&plugin_id, room_id, eff_cookie.as_deref())
        {
            Ok(p) => (Some(p), None),
            Err(e) => (None, Some(e.to_string())),
        };
    serde_json::to_string(&serde_json::json!({
        "manifest": manifest_out,
        "locally_unsigned": is_unsigned,
        "room": room,
        "play": play,
        "play_error": play_error,
    }))
    .map_err(|e| PrismError::InvalidArgument(e.to_string()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use prism_danmaku::protocol::douyu;

    /// Serializes unit tests that mutate the process-global `LIFECYCLE` singleton.
    pub(crate) static TEST_LIFECYCLE_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn lifecycle_relay_failover_and_danmaku_ffi_succeed() {
        let _guard = TEST_LIFECYCLE_LOCK.lock();
        assert!(init_core().is_ok());
        assert!(on_app_pause().is_ok());
        assert!(on_app_resume().is_ok());
        assert!(list_default_spaces().len() >= 5);
        assert_eq!(list_tier1_platforms().len(), 34);

        // 1. Relay session registration with bearer token
        let local_url = relay_register_session(
            "ffi_sess_1".to_string(),
            "https://cdn.example.com/live.flv".to_string(),
            "bilibili".to_string(),
            HashMap::new(),
            true,
            Some("tok-xyz".to_string()),
        )
        .unwrap();
        assert!(local_url.starts_with("http://127.0.0.1:"));
        assert!(local_url.ends_with("/stream/ffi_sess_1?token=tok-xyz"));
        assert!(!relay_is_recording("ffi_sess_1").unwrap());
        relay_unregister_session("ffi_sess_1").unwrap();

        // 2. Failover session circuit breaker shift
        let fid = failover_session_create(vec![
            CdnLine::new("primary", "https://cdn1.example/live.flv", 0),
            CdnLine::new("backup", "https://cdn2.example/live.flv", 1),
        ])
        .unwrap();
        failover_report_failure(fid, "primary", 1000).unwrap();
        failover_report_failure(fid, "primary", 1100).unwrap();
        let best = failover_select_best(fid, 1200).unwrap().unwrap();
        assert_eq!(best.id, "backup");
        assert!(failover_session_close(fid).unwrap());

        // 3. Frame-batched Danmaku session
        let sid = danmaku_session_create(128, 32, 256).unwrap();
        let mut frame = douyu::encode_stt_packet("type@=chatmsg/nn@=旅友/txt@=太美了/col@=0/");
        frame[8..10].copy_from_slice(&douyu::MSG_TYPE_SERVER_TO_CLIENT.to_le_bytes());
        assert_eq!(
            danmaku_session_ingest_packet(sid, "douyu", &frame).unwrap(),
            1
        );
        let batch = danmaku_session_drain_frame(sid, 16).unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].text, "太美了");
        assert_eq!(danmaku_session_stats(sid).unwrap().total_ingested, 1);
        assert!(danmaku_session_close(sid).unwrap());

        // 4. XMLTV EPG Now/Next & v5 JSON import FFI
        let xml = r#"<tv><programme start="20260408120000 +0000" stop="20260408130000 +0000" channel="cctv1"><title>午间新闻</title></programme><programme start="20260408130000 +0000" stop="20260408140000 +0000" channel="cctv1"><title>纪录片</title></programme></tv>"#;
        let (now_prog, next_prog) = parse_xmltv_now_next(xml, "cctv1", 20260408123000);
        assert_eq!(now_prog.map(|p| p.title).as_deref(), Some("午间新闻"));
        assert_eq!(next_prog.map(|p| p.title).as_deref(), Some("纪录片"));

        let v5_json = r#"[{"siteId":"bilibili","roomId":"21452505","userName":"民谣拾光"}]"#;
        let report = import_v5_follows_json(None, v5_json).unwrap();
        assert_eq!(report.imported, 1);
        assert_eq!(report.skipped, 0);

        // 5. Session vault + visible WebView login spec FFI (using temp SQLite DB)
        let tmp_db = std::env::temp_dir().join(format!(
            "prism_ffi_auth_{}_{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let key_hex = "11".repeat(32);
        auth_configure_vault(&tmp_db.to_string_lossy(), &key_hex).unwrap();
        let spec = auth_login_spec("chzzk").unwrap();
        assert!(spec.login_url.starts_with("https://nid.naver.com/"));
        auth_set_cookie("chzzk", None, "NID_AUT=aaa; NID_SES=bbb").unwrap();
        assert_eq!(auth_status("chzzk", None).unwrap(), CredentialStatus::Valid);
        let sessions = auth_list_sessions().unwrap();
        assert!(sessions.iter().any(|s| s.platform_id == "chzzk"));
        assert!(!format!("{sessions:?}").contains("aaa"));
        let challenge = auth_challenge_for("chzzk", "region login required").unwrap();
        assert_eq!(challenge.status, CredentialStatus::Valid);
        assert!(challenge.login_spec.is_some());
        assert!(auth_delete_session("chzzk", None).unwrap());
        let _ = std::fs::remove_file(&tmp_db);
        let _ = std::fs::remove_file(tmp_db.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(tmp_db.with_extension("sqlite-shm"));

        // 6. Store pool reuse, event bus, request cancellation, async CRUD, SSRF IPTV & shutdown
        let tmp_app_db = std::env::temp_dir().join(format!(
            "prism_ffi_async_{}_{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let db_str = tmp_app_db.to_string_lossy().into_owned();
        let mut rx = subscribe_events().unwrap();
        let lc = lifecycle().unwrap();
        lc.runtime.block_on(async {
            // Async import emits TaskProgress on the global event bus
            let rep = import_v5_follows_channel_async(
                Some("imp1".to_string()),
                Some(db_str.clone()),
                v5_json.to_string(),
                "task_imp1".to_string(),
            )
            .await
            .unwrap();
            assert_eq!(rep.imported, 1);

            let mut saw_done_progress = false;
            while let Ok(ev) = rx.try_recv() {
                if matches!(ev, AppEvent::TaskProgress(p) if p.task_id == "task_imp1" && p.done) {
                    saw_done_progress = true;
                }
            }
            assert!(saw_done_progress);

            // Pooled async spaces / policy / move / export / history / IPTV / plugin CRUD
            let policy = ContentFilterPolicy::default();
            assert!(
                store_set_content_filter_policy_async(Some(db_str.clone()), policy)
                    .await
                    .unwrap()
                    .ok
            );
            assert_eq!(
                store_get_content_filter_policy_async(Some(db_str.clone()))
                    .await
                    .unwrap(),
                policy
            );
            assert!(
                store_upsert_space_async(
                    Some(db_str.clone()),
                    SpaceCollection {
                        id: "custom_sp".to_string(),
                        name: "精选".to_string(),
                        icon: "star".to_string(),
                        domains: vec![],
                        pinned_room_keys: vec![],
                        requires_nsfw_opt_in: false,
                    },
                    99,
                )
                .await
                .unwrap()
                .ok
            );
            assert!(
                store_move_follows_to_space_async(
                    Some(db_str.clone()),
                    vec![FollowRef {
                        platform_id: "bilibili".to_string(),
                        room_id: "21452505".to_string(),
                    }],
                    Some("custom_sp".to_string()),
                )
                .await
                .unwrap()
                .ok
            );
            let exported = store_export_follows_json_async(Some(db_str.clone()), policy, false)
                .await
                .unwrap();
            assert!(exported.contains("21452505"));

            assert!(
                store_record_history_async(
                    Some(db_str.clone()),
                    WatchHistoryEntry {
                        id: "hist_async_1".to_string(),
                        platform_id: "bilibili".to_string(),
                        room_id: "21452505".to_string(),
                        title: "Live".to_string(),
                        creator_name: "Host".to_string(),
                        watched_at_ms: 100,
                        duration_secs: 10,
                    },
                )
                .await
                .unwrap()
                .ok
            );
            assert!(
                store_delete_history_async(Some(db_str.clone()), "hist_async_1".to_string())
                    .await
                    .unwrap()
                    .ok
            );
            assert!(
                store_clear_history_async(Some(db_str.clone()))
                    .await
                    .unwrap()
                    .ok
            );

            assert!(
                store_upsert_iptv_subscription_async(
                    Some(db_str.clone()),
                    IptvSubscriptionRecord {
                        id: "sub1".to_string(),
                        name: "News".to_string(),
                        m3u_url: "https://example.com/list.m3u".to_string(),
                        epg_url: String::new(),
                        content_rating: prism_core_types::ContentRating::General,
                        updated_at_ms: 50,
                    },
                )
                .await
                .unwrap()
                .ok
            );
            let sub_page = store_list_iptv_subscriptions_page_async(
                Some(db_str.clone()),
                policy,
                false,
                None,
                10,
            )
            .await
            .unwrap();
            assert_eq!(sub_page.items.len(), 1);
            assert!(
                store_delete_iptv_subscription_async(Some(db_str.clone()), "sub1".to_string())
                    .await
                    .unwrap()
                    .ok
            );

            assert!(
                store_upsert_plugin_async(
                    Some(db_str.clone()),
                    PluginRecord {
                        id: "demo.p".to_string(),
                        name: "Demo".to_string(),
                        version: "1.0.0".to_string(),
                        sha256_hex: "00".repeat(32),
                        enabled: true,
                        source_url: None,
                        content_rating: prism_core_types::ContentRating::General,
                        manifest_json: String::new(),
                        script_source: String::new(),
                        updated_at_ms: 10,
                    },
                )
                .await
                .unwrap()
                .ok
            );
            assert!(
                store_set_plugin_enabled_async(
                    Some(db_str.clone()),
                    "demo.p".to_string(),
                    false,
                    policy,
                    false,
                )
                .await
                .unwrap()
                .ok
            );
            assert_eq!(
                store_list_plugins_async(Some(db_str.clone()), policy, false)
                    .await
                    .unwrap()
                    .len(),
                1
            );
            assert!(
                store_delete_plugin_async(Some(db_str.clone()), "demo.p".to_string())
                    .await
                    .unwrap()
                    .ok
            );

            // Empty batch check succeeds and emits completion event
            assert!(check_live_batch_async(Some("b1".to_string()), vec![], 4)
                .await
                .unwrap()
                .is_empty());

            // StrictSsrf blocks loopback IPTV playlist fetches
            let ssrf_err = fetch_iptv_m3u_async(
                Some("iptv1".to_string()),
                "http://127.0.0.1:9/list.m3u".to_string(),
                None,
                policy,
                false,
            )
            .await
            .unwrap_err();
            assert!(matches!(ssrf_err, AppError::SecurityPolicy(_)));

            // Request cancellation token aborts cleanly
            let (tok, _guard) = register_request(lc, Some("cancel_me"));
            assert!(cancel_request("cancel_me").unwrap());
            let cancel_err = run_cancellable(&tok, async {
                tokio::time::sleep(Duration::from_secs(10)).await;
                Ok::<(), AppError>(())
            })
            .await
            .unwrap_err();
            assert!(cancel_err.is_cancelled());

            // Relay config registration + active recordings + graceful shutdown + resume
            let relay_url = relay_register_with_config_async(RelayRegisterRequest {
                session_id: "ffi_cfg_1".to_string(),
                lease_handle_id: None,
                upstream_url: "https://cdn.example.com/live.flv".to_string(),
                backup_urls: vec!["https://cdn2.example.com/live.flv".to_string()],
                site: "bilibili".to_string(),
                network_mode: NetworkMode::Direct,
                headers: HashMap::new(),
                is_flv: true,
                auth_token: Some("tok-abc".to_string()),
                stall_timeout_ms: Some(5000),
                min_bitrate_bps: Some(128_000),
                expires_at_ms: None,
                lease_lead_ms: None,
            })
            .await
            .unwrap();
            assert!(relay_url.contains("/stream/ffi_cfg_1?token=tok-abc"));
            assert!(relay_active_recordings().unwrap().is_empty());
        });
        assert!(on_app_shutdown().unwrap().ok);
        assert!(on_app_resume().is_ok());

        // Drop pooled store handle before removing temp DB files on Windows
        lc.store_pool.lock().clear();
        let _ = std::fs::remove_file(&tmp_app_db);
        let _ = std::fs::remove_file(tmp_app_db.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(tmp_app_db.with_extension("sqlite-shm"));
    }

    #[test]
    fn resolve_live_input_matches_loaded_plugin_allowed_hosts() {
        let _guard = TEST_LIFECYCLE_LOCK.lock();
        assert!(init_core().is_ok());
        let script = b"function getRoomInfo(id) { return { room_id: id, is_live: false }; }";
        let sha = prism_plugin::compute_script_sha256_hex(script);
        let manifest_json = serde_json::json!({
            "id": "demo_ext_site",
            "name": "Demo Ext Site",
            "version": "1.0.0",
            "author": "local",
            "domains": [{ "kind": "custom", "value": "demo" }],
            "content_rating": "general",
            "allowed_hosts": ["live.example-plugin.org"],
            "script_sha256_hex": sha,
            "signature_hex": ""
        });
        let manifest: PluginManifest = serde_json::from_value(manifest_json).unwrap();
        let verified = verify_plugin_bundle(
            manifest,
            script,
            &PluginVerifyOptions {
                trusted_pubkeys_hex: Vec::new(),
                allow_unsigned_local_dev: true,
            },
            &ContentFilterPolicy::default(),
            false,
        )
        .unwrap();
        let lc = lifecycle().unwrap();
        lc.loaded_plugins
            .write()
            .insert("demo_ext_site".to_string(), verified);

        let direct = resolve_live_input("https://live.example-plugin.org/creator42").unwrap();
        assert_eq!(direct.platform_id, "demo_ext_site");
        assert_eq!(direct.room_id, "creator42");
        assert_eq!(direct.display_name, "Demo Ext Site");

        let nested = resolve_live_input("https://sub.live.example-plugin.org/live/room99").unwrap();
        assert_eq!(nested.platform_id, "demo_ext_site");
        assert_eq!(nested.room_id, "room99");

        lc.loaded_plugins.write().remove("demo_ext_site");
    }

    #[test]
    fn dual_priority_event_ring_preserves_critical_events_under_telemetry_flood() {
        let mut ring = EventRing::new();
        ring.push(AppEvent::KeepAliveDropped {
            handle_id: 42,
            platform_id: "bilibili".to_string(),
            reason: "lease expired".to_string(),
        });
        ring.push(AppEvent::RecordingStateChanged {
            session_id: "rec_critical".to_string(),
            active: false,
            message: "disk full".to_string(),
        });
        // Flood 1,200 non-critical telemetry events (over 2x telemetry capacity 512)
        for i in 0..1_200 {
            ring.push(AppEvent::LiveStatusDelta {
                platform_id: "bilibili".to_string(),
                room_id: format!("r_{i}"),
                is_live: true,
                title: "LIVE".to_string(),
                creator_name: "Host".to_string(),
                cover_url: None,
                viewer_count: 100,
                checked_at_ms: i as i64,
            });
        }
        let batch = ring.poll(0, 16);
        assert!(
            matches!(
                &batch.events[0].event,
                AppEvent::KeepAliveDropped { handle_id: 42, .. }
            ),
            "critical KeepAliveDropped must never be evicted by telemetry flood"
        );
        assert!(
            matches!(
                &batch.events[1].event,
                AppEvent::RecordingStateChanged { session_id, active: false, .. }
                    if session_id == "rec_critical"
            ),
            "critical RecordingStateChanged must drain ahead of telemetry"
        );
    }

    #[test]
    fn rpc_dispatch_covers_hot_route_switch_m3u_epg_headers_and_v2_backup() {
        let _guard = TEST_LIFECYCLE_LOCK.lock();
        assert!(init_core().is_ok());
        let tmp_db = std::env::temp_dir().join(format!(
            "prism_ffi_rpc_track4_{}.sqlite",
            std::process::id()
        ));
        let db_str = tmp_db.to_string_lossy().to_string();
        let rpc_call = |method: &str, params: serde_json::Value| -> serde_json::Value {
            serde_json::from_str(&crate::rpc::dispatch_rpc_json(method, &params.to_string()))
                .unwrap()
        };

        // 1. parse_m3u_playlist_filtered extracts header x-tvg-url
        let m3u_resp = rpc_call(
            "parse_m3u_playlist_filtered",
            serde_json::json!({
                "content": "#EXTM3U x-tvg-url=\"https://epg.example.com/guide.xml.gz\"\n#EXTINF:-1 tvg-id=\"cctv1\",CCTV-1\nhttps://live.example.com/cctv1.m3u8\n",
                "policy": ContentFilterPolicy::default(),
                "is_tv_mode": false
            }),
        );
        assert_eq!(m3u_resp["ok"], true);
        assert_eq!(
            m3u_resp["data"]["epg_urls"][0],
            "https://epg.example.com/guide.xml.gz"
        );
        assert_eq!(m3u_resp["data"]["channels"].as_array().unwrap().len(), 1);

        // 2. set_network_proxy rejects malformed proxy URL fail-closed and honors routing_mode
        let bad_proxy_resp = rpc_call(
            "set_network_proxy",
            serde_json::json!({ "proxy_url": "ftp://invalid-proxy-scheme:1080" }),
        );
        assert_eq!(bad_proxy_resp["ok"], false);
        assert!(
            bad_proxy_resp["error"]["detail"]
                .as_str()
                .unwrap_or("")
                .to_ascii_lowercase()
                .contains("proxy"),
            "unexpected error detail: {bad_proxy_resp}"
        );
        let ok_proxy_resp = rpc_call(
            "set_network_proxy",
            serde_json::json!({ "proxy_url": null, "routing_mode": "smart_split" }),
        );
        assert_eq!(ok_proxy_resp["ok"], true);

        // 2b. parse_proxy_subscription handles Base64 URI list, Clash YAML, and sing-box JSON
        use base64::Engine;
        let raw_uris = "vless://uuid@edge.example.com:443?type=ws#US-Node\nhy2://pass@jp.example.com:8443#JP-Fast\n";
        let b64_sub = base64::engine::general_purpose::STANDARD.encode(raw_uris);
        let sub_b64 = rpc_call(
            "parse_proxy_subscription",
            serde_json::json!({ "raw": b64_sub }),
        );
        assert_eq!(sub_b64["ok"], true);
        assert_eq!(sub_b64["data"].as_array().unwrap().len(), 2);

        let clash_yaml =
            "proxies:\n  - { name: HK-01, type: trojan, server: hk.example.com, port: 443 }\n";
        let sub_yaml = rpc_call(
            "parse_proxy_subscription",
            serde_json::json!({ "raw": clash_yaml }),
        );
        assert_eq!(sub_yaml["ok"], true);
        assert_eq!(sub_yaml["data"][0]["host"], "hk.example.com");

        let singbox_json = r#"{"outbounds":[{"tag":"SG-01","type":"vless","server":"sg.example.com","server_port":443}]}"#;
        let sub_sb = rpc_call(
            "parse_proxy_subscription",
            serde_json::json!({ "raw": singbox_json }),
        );
        assert_eq!(sub_sb["ok"], true);
        assert_eq!(sub_sb["data"][0]["name"], "SG-01");

        // 2c. probe_proxy_nodes rejects loopback, IPv6 ::1, metadata, and RFC1918 targets via StrictSsrf
        let probe_blocked = rpc_call(
            "probe_proxy_nodes",
            serde_json::json!({
                "timeout_ms": 400,
                "nodes": [
                    { "name": "v6", "protocol": "vless", "host": "::1", "port": 443, "raw_uri": "vless://[::1]:443" },
                    { "name": "meta", "protocol": "vless", "host": "169.254.169.254", "port": 80, "raw_uri": "vless://169.254.169.254:80" },
                    { "name": "lan1", "protocol": "vless", "host": "192.168.1.1", "port": 443, "raw_uri": "vless://192.168.1.1:443" },
                    { "name": "lan2", "protocol": "vless", "host": "10.0.0.1", "port": 443, "raw_uri": "vless://10.0.0.1:443" },
                    { "name": "lh", "protocol": "vless", "host": "localhost", "port": 443, "raw_uri": "vless://localhost:443" },
                    { "name": "lo", "protocol": "vless", "host": "127.0.0.1", "port": 443, "raw_uri": "vless://127.0.0.1:443" }
                ]
            }),
        );
        assert_eq!(probe_blocked["ok"], true);
        for item in probe_blocked["data"].as_array().unwrap() {
            assert!(
                item["rtt_ms"].is_null(),
                "expected blocked node rtt_ms to be null: {item}"
            );
        }

        // 2d. fetch_proxy_subscription enforces StrictSsrf against loopback URL
        let fetch_blocked = rpc_call(
            "fetch_proxy_subscription",
            serde_json::json!({ "url": "http://127.0.0.1:9/sub" }),
        );
        assert_eq!(fetch_blocked["ok"], false);
        assert_eq!(fetch_blocked["error"]["code"], "security_policy");

        // 2e. Encrypted app_secret roundtrip + invalid key rejection + exclusion from list_sessions
        let vault_key = "11".repeat(32);
        let cfg_vault = rpc_call(
            "auth_configure_vault",
            serde_json::json!({ "db_path": db_str, "master_key_hex": vault_key }),
        );
        assert_eq!(cfg_vault["ok"], true);
        let set_bad = rpc_call(
            "vault_set_app_secret",
            serde_json::json!({ "key": "bad:key!", "value": "secret" }),
        );
        assert_eq!(set_bad["ok"], false);
        let set_ok = rpc_call(
            "vault_set_app_secret",
            serde_json::json!({ "key": "translate_cloud_api_key", "value": "tok_test_value_123" }),
        );
        assert_eq!(set_ok["ok"], true);
        let get_ok = rpc_call(
            "vault_get_app_secret",
            serde_json::json!({ "key": "translate_cloud_api_key" }),
        );
        assert_eq!(get_ok["ok"], true);
        assert_eq!(get_ok["data"], "tok_test_value_123");
        let sessions = rpc_call("auth_list_sessions", serde_json::json!({}));
        assert_eq!(sessions["ok"], true);
        assert!(sessions["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| !s["account_key"]
                .as_str()
                .unwrap_or("")
                .starts_with("app_secret:")));
        let del_ok = rpc_call(
            "vault_delete_app_secret",
            serde_json::json!({ "key": "translate_cloud_api_key" }),
        );
        assert_eq!(del_ok["ok"], true);
        assert_eq!(del_ok["data"], true);
        let get_after = rpc_call(
            "vault_get_app_secret",
            serde_json::json!({ "key": "translate_cloud_api_key" }),
        );
        assert_eq!(get_after["ok"], true);
        assert!(get_after["data"].is_null());

        // 3. relay_switch_route hot-updates registered session
        let reg_resp = rpc_call(
            "relay_register_session",
            serde_json::json!({
                "session_id": "rpc_hot_1",
                "upstream_url": "https://cdn1.example.com/live.flv",
                "site": "bilibili",
                "is_flv": true,
                "auth_token": "tok1"
            }),
        );
        assert_eq!(reg_resp["ok"], true);

        let sw_resp = rpc_call(
            "relay_switch_route",
            serde_json::json!({
                "session_id": "rpc_hot_1",
                "upstream_url": "https://cdn2.example.com/live.flv",
                "backup_urls": [],
                "expires_at_ms": null
            }),
        );
        assert_eq!(sw_resp["ok"], true);
        assert_eq!(sw_resp["data"], true);

        let unreg_resp = rpc_call(
            "relay_unregister_session",
            serde_json::json!({ "session_id": "rpc_hot_1" }),
        );
        assert_eq!(unreg_resp["ok"], true);

        // 4. export_backup_bundle & import_backup_bundle roundtrip via JSON-RPC
        let exp_resp = rpc_call(
            "export_backup_bundle",
            serde_json::json!({
                "db_path": db_str,
                "policy": ContentFilterPolicy::default(),
                "is_tv_mode": false,
                "client_preferences": { "aesthetic": "editorialGallery" }
            }),
        );
        assert_eq!(exp_resp["ok"], true);
        let raw_bundle = exp_resp["data"]["json"].as_str().unwrap().to_string();

        let imp_resp = rpc_call(
            "import_backup_bundle",
            serde_json::json!({
                "db_path": db_str,
                "raw_json": raw_bundle,
                "policy": ContentFilterPolicy::default(),
                "is_tv_mode": false
            }),
        );
        assert_eq!(imp_resp["ok"], true);
        assert_eq!(
            imp_resp["data"]["client_preferences"]["aesthetic"],
            "editorialGallery"
        );

        let lc = lifecycle().unwrap();
        lc.store_pool.lock().clear();
        let _ = std::fs::remove_file(&tmp_db);
        let _ = std::fs::remove_file(tmp_db.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(tmp_db.with_extension("sqlite-shm"));
    }
}
