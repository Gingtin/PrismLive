//! Thin FFI boundary for `flutter_rust_bridge` v2.
//! Owns the global Tokio runtime, mobile pause/resume cancellation lifecycle,
//! loopback relay + zero-copy recording, multi-CDN failover pools, frame-batched
//! danmaku sessions, and stateless bridge entrypoints for Flutter UI shells.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use prism_core::{DomainClassifier, ResolvedTarget, SiteRegistry};
use prism_core_types::{
    AspectProfile, ContentFilterPolicy, DanmakuEvent, PrismError, PrismResult, ScenePreset,
    SpaceCollection,
};
use prism_danmaku::protocol::{bilibili, douyu};
use prism_danmaku::{DanmakuPipeline, PipelineStats};
use prism_iptv::{filter_channels, parse_m3u, parse_xmltv, EpgProgramme, IptvChannel};
use prism_net::tls_client::{NetworkMode, ProxyConfig};
use prism_plugin::{verify_plugin_bundle, PluginManifest, PluginVerifyOptions};
use prism_record::failover::{CdnLine, FailoverPool};
use prism_record::relay::{LoopbackRelayEngine, StreamSessionConfig};
use prism_store::{import_v5_follows_json as store_import_v5, ImportReport, PrismStore};
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;

struct CoreLifecycle {
    runtime: Runtime,
    foreground_token: Mutex<CancellationToken>,
    relay: Mutex<Option<Arc<LoopbackRelayEngine>>>,
    danmaku_sessions: Mutex<HashMap<u64, DanmakuPipeline>>,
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
        Ok(CoreLifecycle {
            runtime,
            foreground_token: Mutex::new(CancellationToken::new()),
            relay: Mutex::new(None),
            danmaku_sessions: Mutex::new(HashMap::new()),
            failover_pools: Mutex::new(HashMap::new()),
            next_session_id: AtomicU64::new(1),
        })
    });
    res.as_ref()
        .map_err(|e| PrismError::InvalidArgument(format!("runtime init failed: {e}")))
}

pub fn core_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub fn init_core() -> PrismResult<String> {
    let _ = lifecycle()?;
    Ok(core_version().to_string())
}

/// Cancels non-essential background tasks when mobile OS suspends the app.
pub fn on_app_pause() -> PrismResult<()> {
    let lc = lifecycle()?;
    let guard = lc.foreground_token.lock();
    guard.cancel();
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

    let proxy_cfg = ProxyConfig {
        default_proxy,
        ..ProxyConfig::default()
    };
    let handle = lc.runtime.handle().clone();
    let engine = lc
        .runtime
        .block_on(LoopbackRelayEngine::start(proxy_cfg, handle))
        .map_err(|e| PrismError::Network(format!("failed to start loopback relay: {e}")))?;
    let port = engine.port();
    *guard = Some(engine);
    Ok(port)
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
    let _ = relay_ensure_started(None)?;
    let lc = lifecycle()?;
    let guard = lc.relay.lock();
    let engine = guard
        .as_ref()
        .ok_or_else(|| PrismError::Network("loopback relay not initialized".to_string()))?;

    let url = engine.register_session(StreamSessionConfig {
        session_id,
        upstream_url,
        site,
        network_mode: NetworkMode::Direct,
        headers,
        is_flv,
        auth_token,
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
    let mut sessions = lc.danmaku_sessions.lock();
    let pipe = sessions.get_mut(&session_id).ok_or_else(|| {
        PrismError::InvalidArgument(format!("unknown danmaku session `{session_id}`"))
    })?;
    Ok(pipe.drain_frame_batch(max_batch))
}

pub fn danmaku_session_stats(session_id: u64) -> PrismResult<PipelineStats> {
    let lc = lifecycle()?;
    let sessions = lc.danmaku_sessions.lock();
    let pipe = sessions.get(&session_id).ok_or_else(|| {
        PrismError::InvalidArgument(format!("unknown danmaku session `{session_id}`"))
    })?;
    Ok(pipe.stats())
}

pub fn danmaku_session_close(session_id: u64) -> PrismResult<bool> {
    let lc = lifecycle()?;
    Ok(lc.danmaku_sessions.lock().remove(&session_id).is_some())
}

// ---------------------------------------------------------------------------
// Sites, Spaces, IPTV, Scene Presets & Plugins FFI
// ---------------------------------------------------------------------------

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

pub fn resolve_live_input(raw: &str) -> PrismResult<ResolvedTarget> {
    SiteRegistry::with_builtin_tier1().resolve_input(raw)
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
    filter_channels(parse_m3u(content), policy, is_tv_mode)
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
    match platform.trim().to_ascii_lowercase().as_str() {
        "bilibili" => Ok(bilibili::decode_frames(packet)?
            .into_iter()
            .filter_map(|f| match f {
                bilibili::BilibiliFrame::Event(ev) => Some(ev),
                _ => None,
            })
            .collect()),
        "douyu" => douyu::decode_frames(packet),
        other => Err(PrismError::InvalidArgument(format!(
            "unsupported danmaku protocol `{other}`"
        ))),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_relay_failover_and_danmaku_ffi_succeed() {
        assert!(init_core().is_ok());
        assert!(on_app_pause().is_ok());
        assert!(on_app_resume().is_ok());
        assert!(list_default_spaces().len() >= 5);
        assert_eq!(list_tier1_platforms().len(), 6);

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
    }
}
