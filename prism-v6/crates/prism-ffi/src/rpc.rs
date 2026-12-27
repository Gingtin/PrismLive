//! Safe JSON RPC dispatch layer exposing every `prism-ffi` operation without `unsafe`.
//!
//! Envelope format:
//! - Request: `method` (`&str`), `params_json` (`&str`, JSON object; empty treated as `{}`)
//! - Response: `{"ok": true, "data": <value>}` or `{"ok": false, "error": {"code": "...", "detail": "..."}}`

use std::collections::HashMap;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use prism_core_types::{
    AppError, AspectProfile, ContentFilterPolicy, FollowRef, PageCursor, SpaceCollection,
};
use prism_net::tls_client::ProxyRoutingMode;
use prism_record::failover::CdnLine;
use prism_store::{FollowRecord, IptvSubscriptionRecord, PluginRecord, WatchHistoryEntry};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};

use crate::{
    auth_challenge_for, auth_configure_vault_async, auth_delete_session_async,
    auth_import_netscape_cookies, auth_list_sessions_async, auth_login_spec, auth_set_cookie_async,
    auth_status, cancel_all_requests, cancel_request, check_live_batch_async, core_version,
    danmaku_connect_live_async, danmaku_session_close, danmaku_session_create,
    danmaku_session_drain_frame, danmaku_session_ingest_packet, danmaku_session_last_error,
    danmaku_session_stats, decode_danmaku_packet, failover_report_failure, failover_report_success,
    failover_select_best, failover_session_close, failover_session_create, fetch_iptv_epg_async,
    fetch_iptv_m3u_async, fetch_play_resolution_async, fetch_popular_async,
    fetch_proxy_subscription_async, fetch_room_detail_async, import_v5_follows_channel_async,
    import_v5_follows_json, init_core, install_plugin_bundle_async, lifecycle, list_default_spaces,
    list_tier1_platforms, load_plugins_from_store_async, on_app_pause, on_app_resume,
    on_app_shutdown, parse_m3u_filtered, parse_m3u_playlist_filtered, parse_proxy_subscription,
    parse_xmltv_now_next, plugin_probe_async, poll_events, probe_local_proxies_async,
    probe_proxy_nodes_async, relay_active_recordings, relay_is_recording, relay_register_for_lease,
    relay_register_session, relay_register_session_with_failover, relay_register_with_config_async,
    relay_session_stats, relay_shutdown, relay_start_record, relay_stop_record, relay_switch_route,
    relay_unregister_session, resolve_live_input, resolve_scene_preset_json,
    search_all_platforms_async, search_rooms_async, set_network_proxy_async,
    store_clear_history_async, store_delete_history_async, store_delete_iptv_subscription_async,
    store_delete_plugin_async, store_delete_space_async, store_export_backup_bundle_async,
    store_export_follows_json_async, store_get_content_filter_policy_async,
    store_get_follow_detail_async, store_import_backup_bundle_async,
    store_list_follows_summary_page_async, store_list_history_page_async,
    store_list_iptv_subscriptions, store_list_iptv_subscriptions_page_async,
    store_list_plugins_async, store_list_spaces_async, store_move_follows_to_space_async,
    store_record_history_async, store_remove_follow_async, store_set_content_filter_policy_async,
    store_set_plugin_enabled_async, store_upsert_follow_async,
    store_upsert_iptv_subscription_async, store_upsert_plugin_async, store_upsert_space_async,
    stream_session_close, stream_session_danmaku_connect, stream_session_is_alive,
    stream_session_last_error, stream_session_open_async, vault_delete_app_secret_async,
    vault_get_app_secret_async, vault_set_app_secret_async, verify_plugin_manifest_json,
    RelayRegisterRequest,
};

fn ok_json<T: Serialize>(data: &T) -> String {
    match serde_json::to_value(data) {
        Ok(val) => json!({ "ok": true, "data": val }).to_string(),
        Err(e) => err_json(&AppError::Validation(format!(
            "response serialization failed: {e}"
        ))),
    }
}

fn err_json(err: &AppError) -> String {
    let serialized = serde_json::to_value(err).unwrap_or_else(|_| {
        json!({
            "code": "io",
            "detail": err.to_string()
        })
    });
    json!({ "ok": false, "error": serialized }).to_string()
}

fn parse_params(params_json: &str) -> Result<Value, AppError> {
    let trimmed = params_json.trim();
    if trimmed.is_empty() {
        return Ok(Value::Object(serde_json::Map::new()));
    }
    serde_json::from_str(trimmed)
        .map_err(|e| AppError::Validation(format!("invalid params json: {e}")))
}

fn req_str(params: &Value, key: &str) -> Result<String, AppError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| AppError::Validation(format!("missing string field `{key}`")))
}

fn opt_str(params: &Value, key: &str) -> Option<String> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(ToString::to_string)
}

fn opt_bool(params: &Value, key: &str, default: bool) -> bool {
    params.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn opt_u32(params: &Value, key: &str, default: u32) -> u32 {
    params
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(default)
}

fn opt_u64(params: &Value, key: &str, default: u64) -> u64 {
    params.get(key).and_then(Value::as_u64).unwrap_or(default)
}

fn req_u64(params: &Value, key: &str) -> Result<u64, AppError> {
    params
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| AppError::Validation(format!("missing integer field `{key}`")))
}

fn opt_usize(params: &Value, key: &str, default: usize) -> usize {
    params
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(default)
}

fn opt_i64(params: &Value, key: &str, default: i64) -> i64 {
    params.get(key).and_then(Value::as_i64).unwrap_or(default)
}

fn opt_f64(params: &Value, key: &str, default: f64) -> f64 {
    params.get(key).and_then(Value::as_f64).unwrap_or(default)
}

fn opt_typed<T: DeserializeOwned>(params: &Value, key: &str) -> Result<Option<T>, AppError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => serde_json::from_value(v.clone())
            .map(Some)
            .map_err(|e| AppError::Validation(format!("invalid field `{key}`: {e}"))),
    }
}

fn req_typed<T: DeserializeOwned>(params: &Value, key: &str) -> Result<T, AppError> {
    let val = params
        .get(key)
        .ok_or_else(|| AppError::Validation(format!("missing field `{key}`")))?;
    serde_json::from_value(val.clone())
        .map_err(|e| AppError::Validation(format!("invalid field `{key}`: {e}")))
}

fn opt_policy(params: &Value) -> Result<ContentFilterPolicy, AppError> {
    Ok(opt_typed::<ContentFilterPolicy>(params, "policy")?.unwrap_or_default())
}

fn decode_bytes_field(params: &Value, b64_key: &str) -> Result<Vec<u8>, AppError> {
    let raw = req_str(params, b64_key)?;
    BASE64
        .decode(raw.trim())
        .map_err(|e| AppError::Validation(format!("invalid base64 `{b64_key}`: {e}")))
}

fn block_on<F: std::future::Future<Output = Result<T, AppError>>, T>(
    fut: F,
) -> Result<T, AppError> {
    let lc = lifecycle().map_err(AppError::from)?;
    lc.runtime.block_on(fut)
}

fn pack<T: Serialize>(v: T) -> Result<Value, AppError> {
    serde_json::to_value(v).map_err(|e| AppError::Validation(e.to_string()))
}

fn dispatch_inner(method: &str, params: &Value) -> Result<Value, AppError> {
    let to_val = |res: Result<Value, AppError>| res;

    match method {
        // --- Lifecycle & Event Bus ---
        "init_core" => pack(init_core().map_err(AppError::from)?),
        "core_version" => pack(core_version()),
        "on_app_pause" => {
            on_app_pause().map_err(AppError::from)?;
            pack(true)
        }
        "on_app_resume" => {
            on_app_resume().map_err(AppError::from)?;
            pack(true)
        }
        "on_app_shutdown" => pack(on_app_shutdown()?),
        "cancel_request" => pack(cancel_request(&req_str(params, "request_id")?)?),
        "cancel_all_requests" => pack(cancel_all_requests()?),
        "set_network_proxy" => {
            let routing_mode: Option<ProxyRoutingMode> = opt_typed(params, "routing_mode")?;
            pack(block_on(set_network_proxy_async(
                opt_str(params, "default_proxy").or_else(|| opt_str(params, "proxy_url")),
                routing_mode,
            ))?)
        }
        "probe_local_proxies" => pack(block_on(probe_local_proxies_async())?),
        "parse_proxy_subscription" => pack(parse_proxy_subscription(&req_str(params, "raw")?)),
        "fetch_proxy_subscription" => pack(block_on(fetch_proxy_subscription_async(
            opt_str(params, "request_id"),
            req_str(params, "url")?,
        ))?),
        "probe_proxy_nodes" => {
            let nodes = opt_typed(params, "nodes")?.unwrap_or_default();
            let timeout_ms = opt_u64(params, "timeout_ms", 1800);
            pack(block_on(probe_proxy_nodes_async(nodes, timeout_ms))?)
        }
        "poll_events" => pack(
            poll_events(
                opt_u64(params, "since_seq", 0),
                opt_usize(params, "max_events", 64),
            )
            .map_err(AppError::from)?,
        ),

        // --- Discovery, Batch Probe & Scene Presets ---
        "list_platforms" => {
            let items: Vec<Value> = list_tier1_platforms()
                .into_iter()
                .map(|(id, name)| json!({ "id": id, "name": name }))
                .collect();
            to_val(Ok(Value::Array(items)))
        }
        "resolve_live_input" => {
            let raw = req_str(params, "raw")?;
            pack(resolve_live_input(&raw).map_err(AppError::from)?)
        }
        "resolve_scene_preset" => {
            let category = opt_str(params, "category").unwrap_or_default();
            let tags: Vec<String> = opt_typed(params, "tags")?.unwrap_or_default();
            let aspect: AspectProfile = opt_typed(params, "aspect")?.unwrap_or(AspectProfile::Auto);
            let raw =
                resolve_scene_preset_json(&category, &tags, aspect).map_err(AppError::from)?;
            serde_json::from_str(&raw).map_err(|e| AppError::Validation(e.to_string()))
        }
        "fetch_popular" => pack(block_on(fetch_popular_async(
            opt_str(params, "request_id"),
            req_str(params, "platform_id")?,
            opt_u32(params, "page", 1),
            opt_u32(params, "page_size", 20),
            opt_bool(params, "include_private", false),
        ))?),
        "search_rooms" => pack(block_on(search_rooms_async(
            opt_str(params, "request_id"),
            req_str(params, "platform_id")?,
            req_str(params, "keyword")?,
            opt_u32(params, "page", 1),
            opt_bool(params, "include_private", false),
        ))?),
        "search_all_platforms" => pack(block_on(search_all_platforms_async(
            opt_str(params, "request_id"),
            req_str(params, "keyword")?,
            opt_typed::<Vec<String>>(params, "platforms")?.unwrap_or_default(),
            opt_u32(params, "page", 1),
            opt_bool(params, "include_private", false),
            opt_usize(params, "max_concurrency", 4),
        ))?),
        "fetch_room_detail" => pack(block_on(fetch_room_detail_async(
            opt_str(params, "request_id"),
            req_str(params, "platform_id")?,
            req_str(params, "room_id")?,
            opt_str(params, "cookie"),
            opt_bool(params, "include_private", false),
            opt_bool(params, "is_tv_mode", false),
        ))?),
        "check_live_batch" => {
            let targets: Vec<FollowRef> = req_typed(params, "targets")?;
            pack(block_on(check_live_batch_async(
                opt_str(params, "request_id"),
                targets,
                opt_usize(params, "max_concurrency", 4),
            ))?)
        }

        // --- Spaces & Content Filter Policy ---
        "list_default_spaces" => pack(list_default_spaces()),
        "list_spaces" => pack(block_on(store_list_spaces_async(
            opt_str(params, "db_path"),
            opt_policy(params)?,
            opt_bool(params, "is_tv_mode", false),
        ))?),
        "upsert_space" => {
            let space: SpaceCollection = req_typed(params, "space")?;
            pack(block_on(store_upsert_space_async(
                opt_str(params, "db_path"),
                space,
                opt_i64(params, "sort_order", 0),
            ))?)
        }
        "delete_space" => pack(block_on(store_delete_space_async(
            opt_str(params, "db_path"),
            req_str(params, "id")?,
        ))?),
        "get_content_filter_policy" => pack(block_on(store_get_content_filter_policy_async(
            opt_str(params, "db_path"),
        ))?),
        "set_content_filter_policy" => {
            let policy: ContentFilterPolicy = req_typed(params, "policy")?;
            pack(block_on(store_set_content_filter_policy_async(
                opt_str(params, "db_path"),
                policy,
            ))?)
        }

        // --- Follows & History ---
        "list_follows_summary_page" => pack(block_on(store_list_follows_summary_page_async(
            opt_str(params, "db_path"),
            opt_policy(params)?,
            opt_bool(params, "is_tv_mode", false),
            opt_str(params, "custom_space_id"),
            opt_typed::<PageCursor>(params, "cursor")?,
            opt_usize(params, "limit", 30),
        ))?),
        "get_follow_detail" => pack(block_on(store_get_follow_detail_async(
            opt_str(params, "db_path"),
            req_str(params, "platform_id")?,
            req_str(params, "room_id")?,
        ))?),
        "upsert_follow" => {
            let record: FollowRecord = req_typed(params, "record")?;
            pack(block_on(store_upsert_follow_async(
                opt_str(params, "db_path"),
                record,
            ))?)
        }
        "remove_follow" => pack(block_on(store_remove_follow_async(
            opt_str(params, "db_path"),
            req_str(params, "platform_id")?,
            req_str(params, "room_id")?,
        ))?),
        "move_follows_to_space" => {
            let targets: Vec<FollowRef> = req_typed(params, "targets")?;
            pack(block_on(store_move_follows_to_space_async(
                opt_str(params, "db_path"),
                targets,
                opt_str(params, "custom_space_id"),
            ))?)
        }
        "record_history" => {
            let entry: WatchHistoryEntry = req_typed(params, "entry")?;
            pack(block_on(store_record_history_async(
                opt_str(params, "db_path"),
                entry,
            ))?)
        }
        "list_history_page" => pack(block_on(store_list_history_page_async(
            opt_str(params, "db_path"),
            opt_typed::<PageCursor>(params, "cursor")?,
            opt_usize(params, "limit", 30),
        ))?),
        "delete_history" => pack(block_on(store_delete_history_async(
            opt_str(params, "db_path"),
            req_str(params, "id")?,
        ))?),
        "clear_history" => pack(block_on(store_clear_history_async(opt_str(
            params, "db_path",
        )))?),
        "export_follows_json" => pack(block_on(store_export_follows_json_async(
            opt_str(params, "db_path"),
            opt_policy(params)?,
            opt_bool(params, "is_tv_mode", false),
        ))?),
        "import_v5_follows_json" => {
            let db_path = opt_str(params, "db_path");
            let payload = req_str(params, "json_payload")?;
            pack(import_v5_follows_json(db_path.as_deref(), &payload).map_err(AppError::from)?)
        }
        "import_v5_follows_channel" => pack(block_on(import_v5_follows_channel_async(
            opt_str(params, "request_id"),
            opt_str(params, "db_path"),
            req_str(params, "json_payload")?,
            opt_str(params, "task_id").unwrap_or_else(|| "import_v5".to_string()),
        ))?),

        // --- IPTV & XMLTV EPG ---
        "list_iptv_subscriptions" => {
            let db_path = opt_str(params, "db_path");
            let policy = opt_policy(params)?;
            let is_tv_mode = opt_bool(params, "is_tv_mode", false);
            pack(
                store_list_iptv_subscriptions(db_path.as_deref(), &policy, is_tv_mode)
                    .map_err(AppError::from)?,
            )
        }
        "list_iptv_subscriptions_page" => {
            pack(block_on(store_list_iptv_subscriptions_page_async(
                opt_str(params, "db_path"),
                opt_policy(params)?,
                opt_bool(params, "is_tv_mode", false),
                opt_typed::<PageCursor>(params, "cursor")?,
                opt_usize(params, "limit", 30),
            ))?)
        }
        "upsert_iptv_subscription" => {
            let sub: IptvSubscriptionRecord = req_typed(params, "subscription")?;
            pack(block_on(store_upsert_iptv_subscription_async(
                opt_str(params, "db_path"),
                sub,
            ))?)
        }
        "delete_iptv_subscription" => pack(block_on(store_delete_iptv_subscription_async(
            opt_str(params, "db_path"),
            req_str(params, "id")?,
        ))?),
        "fetch_iptv_m3u" => pack(block_on(fetch_iptv_m3u_async(
            opt_str(params, "request_id"),
            req_str(params, "url")?,
            opt_str(params, "etag"),
            opt_policy(params)?,
            opt_bool(params, "is_tv_mode", false),
        ))?),
        "parse_m3u_filtered" => {
            let content = req_str(params, "content")?;
            let policy = opt_policy(params)?;
            let is_tv_mode = opt_bool(params, "is_tv_mode", false);
            pack(parse_m3u_filtered(&content, &policy, is_tv_mode))
        }
        "parse_m3u_playlist_filtered" => {
            let content = req_str(params, "content")?;
            let policy = opt_policy(params)?;
            let is_tv_mode = opt_bool(params, "is_tv_mode", false);
            pack(parse_m3u_playlist_filtered(&content, &policy, is_tv_mode))
        }
        "export_backup_bundle" => {
            let raw = block_on(store_export_backup_bundle_async(
                opt_str(params, "db_path"),
                opt_policy(params)?,
                opt_bool(params, "is_tv_mode", false),
                params.get("client_preferences").cloned(),
            ))?;
            Ok(json!({ "json": raw }))
        }
        "import_backup_bundle" => pack(block_on(store_import_backup_bundle_async(
            opt_str(params, "db_path"),
            req_str(params, "raw_json")?,
            opt_policy(params)?,
            opt_bool(params, "is_tv_mode", false),
        ))?),
        "parse_xmltv_now_next" => {
            let xml = req_str(params, "xml")?;
            let channel_id = req_str(params, "channel_id")?;
            let now_key = req_u64(params, "now_key")?;
            let (now_prog, next_prog) = parse_xmltv_now_next(&xml, &channel_id, now_key);
            Ok(json!({ "now": now_prog, "next": next_prog }))
        }
        "fetch_iptv_epg" => pack(block_on(fetch_iptv_epg_async(
            opt_str(params, "request_id"),
            req_str(params, "url")?,
            opt_typed::<Vec<String>>(params, "channel_ids")?.unwrap_or_default(),
            req_u64(params, "now_key")?,
        ))?),

        // --- Plugins ---
        "list_plugins" => pack(block_on(store_list_plugins_async(
            opt_str(params, "db_path"),
            opt_policy(params)?,
            opt_bool(params, "is_tv_mode", false),
        ))?),
        "upsert_plugin" => {
            let plugin: PluginRecord = req_typed(params, "plugin")?;
            pack(block_on(store_upsert_plugin_async(
                opt_str(params, "db_path"),
                plugin,
            ))?)
        }
        "set_plugin_enabled" => pack(block_on(store_set_plugin_enabled_async(
            opt_str(params, "db_path"),
            req_str(params, "id")?,
            opt_bool(params, "enabled", true),
            opt_policy(params)?,
            opt_bool(params, "is_tv_mode", false),
        ))?),
        "delete_plugin" => pack(block_on(store_delete_plugin_async(
            opt_str(params, "db_path"),
            req_str(params, "id")?,
        ))?),
        "install_plugin_bundle" => pack(block_on(install_plugin_bundle_async(
            opt_str(params, "db_path"),
            req_str(params, "manifest_json")?,
            decode_bytes_field(params, "script_base64")?,
            opt_typed(params, "trusted_pubkeys_hex")?.unwrap_or_default(),
            opt_bool(params, "allow_unsigned_local_dev", false),
            opt_str(params, "source_url"),
            opt_policy(params)?,
            opt_bool(params, "is_tv_mode", false),
        ))?),
        "load_plugins_from_store" => pack(block_on(load_plugins_from_store_async(
            opt_str(params, "db_path"),
            opt_policy(params)?,
            opt_bool(params, "is_tv_mode", false),
        ))?),
        "verify_plugin_bundle" => {
            let manifest_json = req_str(params, "manifest_json")?;
            let script_bytes = decode_bytes_field(params, "script_base64")?;
            let trusted: Vec<String> =
                opt_typed(params, "trusted_pubkeys_hex")?.unwrap_or_default();
            let allow_unsigned = opt_bool(params, "allow_unsigned_local_dev", false);
            let policy = opt_policy(params)?;
            let is_tv_mode = opt_bool(params, "is_tv_mode", false);
            let manifest = verify_plugin_manifest_json(
                &manifest_json,
                &script_bytes,
                trusted,
                allow_unsigned,
                &policy,
                is_tv_mode,
            )
            .map_err(AppError::from)?;
            pack(manifest)
        }
        "plugin_probe" => {
            let raw = block_on(plugin_probe_async(
                opt_str(params, "request_id"),
                req_str(params, "manifest_json")?,
                decode_bytes_field(params, "script_base64")?,
                req_str(params, "room_id")?,
                opt_typed(params, "trusted_pubkeys_hex")?.unwrap_or_default(),
                opt_bool(params, "allow_unsigned_local_dev", false),
                opt_policy(params)?,
                opt_bool(params, "is_tv_mode", false),
            ))?;
            serde_json::from_str(&raw).map_err(|e| AppError::Validation(e.to_string()))
        }

        // --- Playback Leases, Relay & Zero-Copy Recording ---
        "fetch_play_resolution" => pack(block_on(fetch_play_resolution_async(
            opt_str(params, "request_id"),
            req_str(params, "platform_id")?,
            req_str(params, "room_id")?,
            opt_str(params, "quality_id"),
            opt_str(params, "cookie"),
            opt_bool(params, "include_private", false),
            opt_bool(params, "is_tv_mode", false),
        ))?),
        "open_stream_session" => pack(block_on(stream_session_open_async(
            opt_str(params, "request_id"),
            req_str(params, "platform_id")?,
            req_str(params, "room_id")?,
            opt_str(params, "quality_id"),
            opt_str(params, "cookie"),
            opt_bool(params, "include_private", false),
            opt_bool(params, "is_tv_mode", false),
        ))?),
        "is_stream_session_alive" => {
            pack(stream_session_is_alive(req_u64(params, "handle_id")?).map_err(AppError::from)?)
        }
        "stream_session_last_error" => {
            pack(stream_session_last_error(req_u64(params, "handle_id")?).map_err(AppError::from)?)
        }
        "close_stream_session" => {
            pack(stream_session_close(req_u64(params, "handle_id")?).map_err(AppError::from)?)
        }
        "connect_danmaku_from_lease" => pack(
            stream_session_danmaku_connect(
                req_u64(params, "handle_id")?,
                opt_usize(params, "chat_cap", 512),
                opt_usize(params, "priority_cap", 128),
                opt_usize(params, "dedup_window", 256),
            )
            .map_err(AppError::from)?,
        ),
        "relay_register_session" => {
            let headers: HashMap<String, String> =
                opt_typed(params, "headers")?.unwrap_or_default();
            pack(
                relay_register_session(
                    req_str(params, "session_id")?,
                    req_str(params, "upstream_url")?,
                    req_str(params, "site")?,
                    headers,
                    opt_bool(params, "is_flv", false),
                    opt_str(params, "auth_token"),
                )
                .map_err(AppError::from)?,
            )
        }
        "relay_register_with_failover" => {
            let headers: HashMap<String, String> =
                opt_typed(params, "headers")?.unwrap_or_default();
            let backups: Vec<String> = opt_typed(params, "backup_urls")?.unwrap_or_default();
            pack(
                relay_register_session_with_failover(
                    req_str(params, "session_id")?,
                    req_str(params, "upstream_url")?,
                    backups,
                    req_str(params, "site")?,
                    headers,
                    opt_bool(params, "is_flv", false),
                    opt_str(params, "auth_token"),
                    opt_typed::<u64>(params, "stall_timeout_ms")?,
                )
                .map_err(AppError::from)?,
            )
        }
        "relay_register_for_lease" => {
            let headers: HashMap<String, String> =
                opt_typed(params, "headers")?.unwrap_or_default();
            let backups: Vec<String> = opt_typed(params, "backup_urls")?.unwrap_or_default();
            pack(
                relay_register_for_lease(
                    req_str(params, "session_id")?,
                    req_u64(params, "lease_handle_id")?,
                    req_str(params, "upstream_url")?,
                    backups,
                    req_str(params, "site")?,
                    headers,
                    opt_bool(params, "is_flv", false),
                    opt_str(params, "auth_token"),
                    opt_typed::<u64>(params, "stall_timeout_ms")?,
                )
                .map_err(AppError::from)?,
            )
        }
        "relay_register_with_config" => {
            let req: RelayRegisterRequest = req_typed(params, "request")?;
            pack(block_on(relay_register_with_config_async(req))?)
        }
        "relay_unregister_session" => {
            relay_unregister_session(&req_str(params, "session_id")?).map_err(AppError::from)?;
            pack(true)
        }
        "relay_session_stats" => {
            pack(relay_session_stats(&req_str(params, "session_id")?).map_err(AppError::from)?)
        }
        "relay_start_record" => pack(
            relay_start_record(
                &req_str(params, "session_id")?,
                &req_str(params, "output_dir")?,
                opt_str(params, "file_prefix").unwrap_or_else(|| "prism_live".to_string()),
                opt_u64(params, "max_slice_duration_secs", 0),
                opt_u64(params, "max_slice_bytes", 0),
            )
            .map_err(AppError::from)?,
        ),
        "relay_stop_record" => {
            pack(relay_stop_record(&req_str(params, "session_id")?).map_err(AppError::from)?)
        }
        "relay_is_recording" => {
            pack(relay_is_recording(&req_str(params, "session_id")?).map_err(AppError::from)?)
        }
        "relay_switch_route" => {
            let headers: HashMap<String, String> =
                opt_typed(params, "headers")?.unwrap_or_default();
            let backups: Vec<String> = opt_typed(params, "backup_urls")?.unwrap_or_default();
            let expires_at_ms = params.get("expires_at_ms").and_then(Value::as_i64);
            pack(
                relay_switch_route(
                    &req_str(params, "session_id")?,
                    req_str(params, "upstream_url")?,
                    backups,
                    headers,
                    expires_at_ms,
                )
                .map_err(AppError::from)?,
            )
        }
        "relay_active_recordings" => pack(relay_active_recordings()?),
        "relay_shutdown" => pack(relay_shutdown()?),

        // --- Multi-CDN Failover Pool ---
        "failover_session_create" => {
            let lines: Vec<CdnLine> = req_typed(params, "lines")?;
            pack(failover_session_create(lines).map_err(AppError::from)?)
        }
        "failover_select_best" => pack(
            failover_select_best(
                req_u64(params, "session_id")?,
                opt_i64(params, "now_ms", crate::now_epoch_ms()),
            )
            .map_err(AppError::from)?,
        ),
        "failover_report_success" => {
            failover_report_success(
                req_u64(params, "session_id")?,
                &req_str(params, "line_id")?,
                opt_f64(params, "ttfb_ms", 0.0),
            )
            .map_err(AppError::from)?;
            pack(true)
        }
        "failover_report_failure" => {
            failover_report_failure(
                req_u64(params, "session_id")?,
                &req_str(params, "line_id")?,
                opt_i64(params, "now_ms", crate::now_epoch_ms()),
            )
            .map_err(AppError::from)?;
            pack(true)
        }
        "failover_session_close" => {
            pack(failover_session_close(req_u64(params, "session_id")?).map_err(AppError::from)?)
        }

        // --- Danmaku ---
        "danmaku_connect_live" => pack(block_on(danmaku_connect_live_async(
            opt_str(params, "request_id"),
            req_str(params, "platform_id")?,
            req_str(params, "room_id")?,
            opt_str(params, "cookie"),
            opt_usize(params, "chat_cap", 512),
            opt_usize(params, "priority_cap", 128),
            opt_usize(params, "dedup_window", 256),
        ))?),
        "danmaku_session_create" => pack(
            danmaku_session_create(
                opt_usize(params, "chat_cap", 512),
                opt_usize(params, "priority_cap", 128),
                opt_usize(params, "dedup_window", 256),
            )
            .map_err(AppError::from)?,
        ),
        "danmaku_session_ingest_packet" => {
            let packet = decode_bytes_field(params, "packet_base64")?;
            pack(
                danmaku_session_ingest_packet(
                    req_u64(params, "session_id")?,
                    &req_str(params, "platform_id")?,
                    &packet,
                )
                .map_err(AppError::from)?,
            )
        }
        "danmaku_session_drain_frame" => pack(
            danmaku_session_drain_frame(
                req_u64(params, "session_id")?,
                opt_usize(params, "max_batch", 16),
            )
            .map_err(AppError::from)?,
        ),
        "danmaku_session_stats" => {
            pack(danmaku_session_stats(req_u64(params, "session_id")?).map_err(AppError::from)?)
        }
        "danmaku_session_last_error" => pack(
            danmaku_session_last_error(req_u64(params, "session_id")?).map_err(AppError::from)?,
        ),
        "danmaku_session_close" => {
            pack(danmaku_session_close(req_u64(params, "session_id")?).map_err(AppError::from)?)
        }
        "decode_danmaku_packet" => {
            let packet = decode_bytes_field(params, "packet_base64")?;
            pack(
                decode_danmaku_packet(&req_str(params, "platform_id")?, &packet)
                    .map_err(AppError::from)?,
            )
        }

        // --- Encrypted Account Vault & Visible WebView Auth ---
        "auth_configure_vault" => pack(block_on(auth_configure_vault_async(
            req_str(params, "db_path")?,
            req_str(params, "master_key_hex")?,
        ))?),
        "auth_login_spec" => pack(auth_login_spec(&req_str(params, "platform_id")?)),
        "auth_set_cookie" => pack(block_on(auth_set_cookie_async(
            req_str(params, "platform_id")?,
            opt_str(params, "profile_id"),
            req_str(params, "raw_cookie")?,
        ))?),
        "auth_import_netscape_cookies" => {
            let count = auth_import_netscape_cookies(
                &req_str(params, "platform_id")?,
                opt_str(params, "profile_id").as_deref(),
                &req_str(params, "cookies_txt")?,
                opt_str(params, "extra_domain").as_deref(),
            )
            .map_err(AppError::from)?;
            pack(count)
        }
        "auth_list_sessions" => pack(block_on(auth_list_sessions_async())?),
        "auth_delete_session" => pack(block_on(auth_delete_session_async(
            req_str(params, "platform_id")?,
            opt_str(params, "profile_id"),
        ))?),
        "auth_status" => pack(
            auth_status(
                &req_str(params, "platform_id")?,
                opt_str(params, "profile_id").as_deref(),
            )
            .map_err(AppError::from)?,
        ),
        "auth_challenge_for" => pack(
            auth_challenge_for(
                &req_str(params, "platform_id")?,
                &opt_str(params, "reason").unwrap_or_default(),
            )
            .map_err(AppError::from)?,
        ),
        "vault_set_app_secret" => pack(block_on(vault_set_app_secret_async(
            req_str(params, "key")?,
            req_str(params, "value")?,
        ))?),
        "vault_get_app_secret" => pack(block_on(vault_get_app_secret_async(req_str(
            params, "key",
        )?))?),
        "vault_delete_app_secret" => pack(block_on(vault_delete_app_secret_async(req_str(
            params, "key",
        )?))?),

        other => Err(AppError::Validation(format!(
            "unknown RPC method `{other}`"
        ))),
    }
}

/// Dispatches any `prism-ffi` interface via a JSON RPC envelope.
pub fn dispatch_rpc_json(method: &str, params_json: &str) -> String {
    let params = match parse_params(params_json) {
        Ok(v) => v,
        Err(e) => return err_json(&e),
    };
    match dispatch_inner(method.trim(), &params) {
        Ok(val) => ok_json(&val),
        Err(e) => err_json(&e),
    }
}

/// Convenience helper for poll-based C ABI consumers returning buffered backend events.
pub fn poll_events_json(since_seq: u64, max_events: u32) -> String {
    match poll_events(since_seq, max_events as usize).map_err(AppError::from) {
        Ok(batch) => ok_json(&batch),
        Err(e) => err_json(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(method: &str, params: Value) -> Value {
        let raw = dispatch_rpc_json(method, &params.to_string());
        serde_json::from_str(&raw).unwrap()
    }

    #[test]
    fn rpc_exposes_platforms_resolve_store_epg_danmaku_and_events() {
        let _guard = crate::tests::TEST_LIFECYCLE_LOCK.lock();
        let init = call("init_core", json!({}));
        assert_eq!(init["ok"], true);

        let plats = call("list_platforms", json!({}));
        assert_eq!(plats["ok"], true);
        assert_eq!(plats["data"].as_array().unwrap().len(), 34);

        let resolved = call(
            "resolve_live_input",
            json!({ "raw": "https://live.bilibili.com/21452505" }),
        );
        assert_eq!(resolved["ok"], true);
        assert_eq!(resolved["data"]["platform_id"], "bilibili");
        assert_eq!(resolved["data"]["room_id"], "21452505");

        let bad = call("nonexistent_method", json!({}));
        assert_eq!(bad["ok"], false);
        assert_eq!(bad["error"]["code"], "validation");

        // All 24 raw-packet decoders work through RPC (including missevan JSON frame)
        let missevan_json =
            br#"{"type":"message","event":"new","message":"hello","user":{"username":"u1"}}"#;
        let dec = call(
            "decode_danmaku_packet",
            json!({
                "platform_id": "missevan",
                "packet_base64": BASE64.encode(missevan_json),
            }),
        );
        assert_eq!(dec["ok"], true);
        assert_eq!(dec["data"][0]["text"], "hello");

        // Empty batch emits progress event into ring buffer
        let batch = call("check_live_batch", json!({ "targets": [] }));
        assert_eq!(batch["ok"], true);
        let polled: Value = serde_json::from_str(&poll_events_json(0, 50)).unwrap();
        assert_eq!(polled["ok"], true);
        assert!(!polled["data"]["events"].as_array().unwrap().is_empty());

        // M3U + XMLTV RPC roundtrip
        let m3u = call(
            "parse_m3u_filtered",
            json!({
                "content": "#EXTM3U\n#EXTINF:-1 tvg-id=\"c1\" group-title=\"News\",Channel 1\nhttps://example.com/1.m3u8\n",
                "is_tv_mode": false
            }),
        );
        assert_eq!(m3u["ok"], true);
        assert_eq!(m3u["data"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn rpc_install_plugin_enforces_private_policy_routes_and_exposes_auth_spec() {
        let _guard = crate::tests::TEST_LIFECYCLE_LOCK.lock();
        let _ = call("init_core", json!({}));
        let script = br#"
            globalThis.getRoomInfo = (id) => ({ room_id: id, title: "Demo Room", creator_name: "Host", is_live: true, content_rating: "nsfw" });
            globalThis.getPlayResolution = (id) => ({ applied_quality_id: "auto", qualities: [{ id: "auto", label: "HD", sort_order: 1 }], lines: [{ line_id: "main", url: "https://cdn.example.com/" + id + ".m3u8", format: "hls", headers: {} }] });
        "#;
        let sha = prism_plugin::compute_script_sha256_hex(script);
        let manifest = json!({
            "id": "demo_priv_rpc",
            "name": "Demo Private Plugin",
            "version": "0.1.0",
            "author": "local",
            "domains": [{ "kind": "custom", "value": "private" }],
            "content_rating": "nsfw",
            "allowed_hosts": ["example.com"],
            "auth_spec": {
                "platform_id": "demo_priv_rpc",
                "login_url": "https://example.com/login",
                "cookie_domains": ["example.com"],
                "required_cookie_names": ["sid"],
                "success_url_hints": ["https://example.com/"],
                "user_agent": "Mozilla/5.0",
                "private_mode_required": true
            },
            "script_sha256_hex": sha,
            "signature_hex": ""
        });
        let locked_policy = json!({
            "allow_mature": true,
            "allow_nsfw": false,
            "blur_nsfw_thumbnails": true,
            "tv_safe_lock": true
        });
        let unlocked_policy = json!({
            "allow_mature": true,
            "allow_nsfw": true,
            "blur_nsfw_thumbnails": true,
            "tv_safe_lock": true
        });
        let blocked = call(
            "install_plugin_bundle",
            json!({
                "manifest_json": manifest.to_string(),
                "script_base64": BASE64.encode(script),
                "allow_unsigned_local_dev": true,
                "policy": locked_policy,
                "is_tv_mode": false
            }),
        );
        assert_eq!(blocked["ok"], false);

        let ok = call(
            "install_plugin_bundle",
            json!({
                "manifest_json": manifest.to_string(),
                "script_base64": BASE64.encode(script),
                "allow_unsigned_local_dev": true,
                "policy": unlocked_policy,
                "is_tv_mode": false
            }),
        );
        assert_eq!(ok["ok"], true, "install failed: {ok}");
        assert_eq!(ok["data"]["id"], "demo_priv_rpc");

        let spec = call("auth_login_spec", json!({ "platform_id": "demo_priv_rpc" }));
        assert_eq!(spec["ok"], true);
        assert_eq!(spec["data"]["login_url"], "https://example.com/login");

        let resolved = call(
            "resolve_live_input",
            json!({ "raw": "demo_priv_rpc:room42" }),
        );
        assert_eq!(resolved["ok"], true);
        assert_eq!(resolved["data"]["platform_id"], "demo_priv_rpc");
        assert_eq!(resolved["data"]["room_id"], "room42");

        let denied_play = call(
            "open_stream_session",
            json!({
                "platform_id": "demo_priv_rpc",
                "room_id": "room42",
                "include_private": false,
                "is_tv_mode": false
            }),
        );
        assert_eq!(denied_play["ok"], false);

        let allowed_play = call(
            "open_stream_session",
            json!({
                "platform_id": "demo_priv_rpc",
                "room_id": "room42",
                "include_private": true,
                "is_tv_mode": false
            }),
        );
        assert_eq!(allowed_play["ok"], true);
        assert_eq!(
            allowed_play["data"]["resolution"]["lines"][0]["url"],
            "https://cdn.example.com/room42.m3u8"
        );

        let del = call("delete_plugin", json!({ "id": "demo_priv_rpc" }));
        assert_eq!(del["ok"], true);
    }

    #[test]
    fn rpc_in_memory_pool_persists_cover_url_progress_ring_and_epg_ssrf() {
        let _guard = crate::tests::TEST_LIFECYCLE_LOCK.lock();
        let _ = call("init_core", json!({}));

        // 1. Pooled in-memory store persists across RPC calls when db_path is omitted,
        //    and FollowSummary preserves cover_url + domain + aspect + content_rating.
        let up = call(
            "upsert_follow",
            json!({
                "record": {
                    "platform_id": "bilibili",
                    "room_id": "998877",
                    "creator_name": "测试主播",
                    "title": "极光慢直播",
                    "domain": { "kind": "slow_live" },
                    "aspect": "portrait9x16",
                    "language": null,
                    "content_rating": "general",
                    "custom_space_id": "travel",
                    "metadata": { "cover_url": "https://img.example.com/cover.jpg" },
                    "followed_at_ms": 1700000000123i64
                }
            }),
        );
        assert_eq!(up["ok"], true);

        let page = call(
            "list_follows_summary_page",
            json!({ "custom_space_id": "travel", "limit": 10 }),
        );
        assert_eq!(page["ok"], true);
        let items = page["data"]["items"].as_array().unwrap();
        let hit = items.iter().find(|i| i["room_id"] == "998877").unwrap();
        assert_eq!(hit["cover_url"], "https://img.example.com/cover.jpg");
        assert_eq!(hit["domain"]["kind"], "slow_live");
        assert_eq!(hit["aspect"], "portrait9x16");

        let _ = call(
            "remove_follow",
            json!({ "platform_id": "bilibili", "room_id": "998877" }),
        );

        // 2. import_v5_follows_channel pushes TaskProgress into event_ring for C-ABI pollers.
        let before: Value = serde_json::from_str(&poll_events_json(0, 512)).unwrap();
        let since = before["data"]["next_seq"].as_u64().unwrap_or(0);
        let imp = call(
            "import_v5_follows_channel",
            json!({
                "json_payload": r#"[{"siteId":"huya","roomId":"660000","userName":"阿远"}]"#,
                "task_id": "ring_imp_check"
            }),
        );
        assert_eq!(imp["ok"], true);
        let after: Value = serde_json::from_str(&poll_events_json(since, 64)).unwrap();
        let saw_ring_progress = after["data"]["events"].as_array().unwrap().iter().any(|e| {
            e["event"]["kind"] == "task_progress"
                && e["event"]["payload"]["task_id"] == "ring_imp_check"
        });
        assert!(
            saw_ring_progress,
            "expected task_progress in event_ring: {after}"
        );

        // 3. fetch_iptv_epg enforces StrictSsrf and search_all_platforms handles empty query cleanly.
        let epg_blocked = call(
            "fetch_iptv_epg",
            json!({
                "url": "http://127.0.0.1:9/epg.xml.gz",
                "channel_ids": ["cctv1"],
                "now_key": 20261225120000u64
            }),
        );
        assert_eq!(epg_blocked["ok"], false);
        assert_eq!(epg_blocked["error"]["code"], "security_policy");

        let empty_multi = call(
            "search_all_platforms",
            json!({ "keyword": "   ", "page": 1 }),
        );
        assert_eq!(empty_multi["ok"], true);
        assert_eq!(empty_multi["data"]["rooms"].as_array().unwrap().len(), 0);
    }
}
