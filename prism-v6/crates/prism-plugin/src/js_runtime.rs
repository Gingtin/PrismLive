//! Sandboxed QuickJS-NG plugin runtime running on a dedicated OS thread actor (ADR-005).
//!
//! Security guarantees:
//! - Accepts only [`VerifiedPlugin`] bundles produced by `verify_plugin_bundle` (SHA-256 + Ed25519 + private mode/TV policy).
//! - Fresh QuickJS-NG [`Runtime`] + [`Context`] per invocation (no cross-plugin global leakage).
//! - Strict memory cap, stack cap, CPU wall-clock interrupt guard, and per-call HTTP request cap.
//! - Every outbound HTTP call passes BOTH `manifest.allowed_hosts` matching AND `StealthTlsClient` SSRF checks.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bytes::Bytes;
use prism_core_types::{
    AspectProfile, ContentDomain, ContentRating, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use rquickjs::{Context, Function, Runtime};
use serde_json::{json, Value};
use tokio::runtime::Handle;
use url::Url;

use crate::actor::host_matches_allowlist;
use crate::verify::{PluginManifest, VerifiedPlugin};

const JS_BOOTSTRAP: &str = r#"
globalThis.prism = {
    fetchText(url, opts) {
        const o = opts || {};
        const method = typeof o.method === 'string' ? o.method : 'GET';
        const headersJson = o.headers ? JSON.stringify(o.headers) : '{}';
        const body = typeof o.body === 'string' ? o.body : '';
        const raw = globalThis.__prism_http_request(method, String(url), headersJson, body);
        const res = JSON.parse(raw);
        if (!res.ok) {
            throw new Error(res.error || 'prism http request failed');
        }
        return res;
    },
    fetchJson(url, opts) {
        const res = this.fetchText(url, opts);
        return JSON.parse(res.body);
    }
};
"#;

#[derive(Debug, Clone, Copy)]
pub struct JsPluginLimits {
    pub memory_limit_bytes: usize,
    pub max_stack_bytes: usize,
    pub exec_timeout: Duration,
    pub max_http_requests_per_call: usize,
}

impl Default for JsPluginLimits {
    fn default() -> Self {
        Self {
            memory_limit_bytes: 16 * 1024 * 1024,
            max_stack_bytes: 1024 * 1024,
            exec_timeout: Duration::from_secs(3),
            max_http_requests_per_call: 16,
        }
    }
}

enum JsCmd {
    Register {
        plugin: Box<VerifiedPlugin>,
        reply: Sender<PrismResult<()>>,
    },
    Unregister {
        plugin_id: String,
        reply: Sender<bool>,
    },
    List {
        reply: Sender<Vec<PluginManifest>>,
    },
    CallJson {
        plugin_id: String,
        call_expr: String,
        session_cookie: Option<String>,
        reply: Sender<PrismResult<Value>>,
    },
    Shutdown,
}

/// Dedicated single-OS-thread QuickJS-NG sandbox host.
pub struct JsPluginRuntime {
    tx: Sender<JsCmd>,
    caller_timeout: Duration,
    handle: Option<JoinHandle<()>>,
}

impl JsPluginRuntime {
    pub fn spawn(
        http: Arc<StealthTlsClient>,
        rt_handle: Handle,
        limits: JsPluginLimits,
    ) -> PrismResult<Self> {
        let (tx, rx) = mpsc::channel::<JsCmd>();
        let caller_timeout = limits.exec_timeout.saturating_add(Duration::from_secs(10));
        let handle = thread::Builder::new()
            .name("prism-quickjs-actor".to_string())
            .spawn(move || event_loop(rx, http, rt_handle, limits))
            .map_err(|e| PrismError::Plugin(format!("failed to spawn QuickJS actor: {e}")))?;

        Ok(Self {
            tx,
            caller_timeout,
            handle: Some(handle),
        })
    }

    pub fn register(&self, plugin: VerifiedPlugin) -> PrismResult<()> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(JsCmd::Register {
                plugin: Box::new(plugin),
                reply: reply_tx,
            })
            .map_err(|_| PrismError::Plugin("QuickJS actor channel closed".to_string()))?;
        reply_rx
            .recv_timeout(self.caller_timeout)
            .map_err(|_| PrismError::Plugin("QuickJS register timed out".to_string()))?
    }

    pub fn unregister(&self, plugin_id: &str) -> bool {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self
            .tx
            .send(JsCmd::Unregister {
                plugin_id: plugin_id.to_string(),
                reply: reply_tx,
            })
            .is_err()
        {
            return false;
        }
        reply_rx.recv_timeout(self.caller_timeout).unwrap_or(false)
    }

    pub fn list_loaded(&self) -> PrismResult<Vec<PluginManifest>> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(JsCmd::List { reply: reply_tx })
            .map_err(|_| PrismError::Plugin("QuickJS actor channel closed".to_string()))?;
        reply_rx
            .recv_timeout(self.caller_timeout)
            .map_err(|_| PrismError::Plugin("QuickJS list timed out".to_string()))
    }

    /// Evaluates `call_expr` inside the plugin's isolated QuickJS-NG sandbox and returns its JSON output.
    pub fn call_json(&self, plugin_id: &str, call_expr: &str) -> PrismResult<Value> {
        self.call_json_with_cookie(plugin_id, call_expr, None)
    }

    /// Evaluates `call_expr`, keeping `session_cookie` strictly inside Rust and injecting it
    /// only on HTTPS requests matching BOTH `manifest.allowed_hosts` and `manifest.auth_spec.cookie_domains`.
    pub fn call_json_with_cookie(
        &self,
        plugin_id: &str,
        call_expr: &str,
        session_cookie: Option<&str>,
    ) -> PrismResult<Value> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(JsCmd::CallJson {
                plugin_id: plugin_id.to_string(),
                call_expr: call_expr.to_string(),
                session_cookie: session_cookie.map(ToString::to_string),
                reply: reply_tx,
            })
            .map_err(|_| PrismError::Plugin("QuickJS actor channel closed".to_string()))?;
        reply_rx
            .recv_timeout(self.caller_timeout)
            .map_err(|_| PrismError::Plugin("QuickJS execution timed out".to_string()))?
    }

    fn parse_room_object(
        plugin_id: &str,
        fallback_room_id: &str,
        obj: &serde_json::Map<String, Value>,
    ) -> RoomSnapshot {
        let room_id = obj
            .get("room_id")
            .or_else(|| obj.get("roomId"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback_room_id)
            .to_string();
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let creator_name = obj
            .get("creator_name")
            .or_else(|| obj.get("creatorName"))
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();
        let cover_url = obj
            .get("cover_url")
            .or_else(|| obj.get("coverUrl"))
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .map(ToString::to_string);
        let is_live = obj
            .get("is_live")
            .or_else(|| obj.get("isLive"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let content_rating = match obj
            .get("content_rating")
            .and_then(Value::as_str)
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
        {
            Some("nsfw") => ContentRating::Nsfw,
            Some("mature") => ContentRating::Mature,
            _ => ContentRating::General,
        };
        let tags = obj
            .get("tags")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();

        RoomSnapshot {
            platform_id: plugin_id.to_string(),
            room_id,
            title,
            creator_name,
            cover_url,
            is_live,
            domain: ContentDomain::Custom(plugin_id.to_string()),
            aspect: AspectProfile::Auto,
            language: obj
                .get("language")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            content_rating,
            tags,
            metadata: BTreeMap::new(),
        }
    }

    /// Calls `globalThis.getRoomInfo(roomId)` inside the verified plugin script.
    pub fn fetch_room_info(&self, plugin_id: &str, room_id: &str) -> PrismResult<RoomSnapshot> {
        self.fetch_room_info_with_cookie(plugin_id, room_id, None)
    }

    pub fn fetch_room_info_with_cookie(
        &self,
        plugin_id: &str,
        room_id: &str,
        session_cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let arg = serde_json::to_string(room_id)
            .map_err(|e| PrismError::InvalidArgument(e.to_string()))?;
        let val = self.call_json_with_cookie(
            plugin_id,
            &format!("globalThis.getRoomInfo({arg})"),
            session_cookie,
        )?;
        let obj = val
            .as_object()
            .ok_or_else(|| PrismError::Plugin("getRoomInfo must return an object".to_string()))?;
        Ok(Self::parse_room_object(plugin_id, room_id, obj))
    }

    fn parse_room_page(plugin_id: &str, val: Value) -> LiveRoomPage {
        let Some(obj) = val.as_object() else {
            return LiveRoomPage {
                rooms: vec![],
                has_more: false,
            };
        };
        let rooms = obj
            .get("rooms")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let m = item.as_object()?;
                        let rid = m
                            .get("room_id")
                            .or_else(|| m.get("roomId"))
                            .and_then(Value::as_str)?;
                        Some(Self::parse_room_object(plugin_id, rid, m))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let has_more = obj
            .get("has_more")
            .or_else(|| obj.get("hasMore"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        LiveRoomPage { rooms, has_more }
    }

    /// Calls optional `globalThis.getPopular(page)` inside the verified plugin script.
    pub fn fetch_popular_with_cookie(
        &self,
        plugin_id: &str,
        page: u32,
        session_cookie: Option<&str>,
    ) -> PrismResult<LiveRoomPage> {
        let expr = format!(
            "(typeof globalThis.getPopular === 'function' ? globalThis.getPopular({page}) : {{ rooms: [], has_more: false }})"
        );
        let val = self.call_json_with_cookie(plugin_id, &expr, session_cookie)?;
        Ok(Self::parse_room_page(plugin_id, val))
    }

    /// Calls optional `globalThis.searchRooms(keyword, page)` inside the verified plugin script.
    pub fn search_rooms_with_cookie(
        &self,
        plugin_id: &str,
        keyword: &str,
        page: u32,
        session_cookie: Option<&str>,
    ) -> PrismResult<LiveRoomPage> {
        let kw = serde_json::to_string(keyword)
            .map_err(|e| PrismError::InvalidArgument(e.to_string()))?;
        let expr = format!(
            "(typeof globalThis.searchRooms === 'function' ? globalThis.searchRooms({kw}, {page}) : {{ rooms: [], has_more: false }})"
        );
        let val = self.call_json_with_cookie(plugin_id, &expr, session_cookie)?;
        Ok(Self::parse_room_page(plugin_id, val))
    }

    /// Calls `globalThis.getPlayResolution(roomId)` inside the verified plugin script.
    pub fn fetch_play_resolution(
        &self,
        plugin_id: &str,
        room_id: &str,
    ) -> PrismResult<PlayResolution> {
        self.fetch_play_resolution_with_cookie(plugin_id, room_id, None)
    }

    pub fn fetch_play_resolution_with_cookie(
        &self,
        plugin_id: &str,
        room_id: &str,
        session_cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let arg = serde_json::to_string(room_id)
            .map_err(|e| PrismError::InvalidArgument(e.to_string()))?;
        let val = self.call_json_with_cookie(
            plugin_id,
            &format!("globalThis.getPlayResolution({arg})"),
            session_cookie,
        )?;
        let obj = val.as_object().ok_or_else(|| {
            PrismError::Plugin("getPlayResolution must return an object".to_string())
        })?;
        let lines_arr = obj
            .get("lines")
            .and_then(Value::as_array)
            .ok_or_else(|| PrismError::Plugin("getPlayResolution missing `lines`".to_string()))?;
        let mut lines = Vec::new();
        for item in lines_arr {
            let Some(url) = item
                .get("url")
                .and_then(Value::as_str)
                .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            else {
                continue;
            };
            let format = match item
                .get("format")
                .and_then(Value::as_str)
                .map(|s| s.to_ascii_lowercase())
                .as_deref()
            {
                Some("flv") => StreamFormat::Flv,
                Some("hls") => StreamFormat::Hls,
                _ if url.to_ascii_lowercase().contains(".flv") => StreamFormat::Flv,
                _ if url.to_ascii_lowercase().contains(".m3u8") => StreamFormat::Hls,
                _ => StreamFormat::Other,
            };
            let mut headers = BTreeMap::new();
            if let Some(hobj) = item.get("headers").and_then(Value::as_object) {
                for (k, v) in hobj {
                    if let Some(vs) = v.as_str() {
                        headers.insert(k.clone(), vs.to_string());
                    }
                }
            }
            lines.push(PlayLine {
                line_id: item
                    .get("line_id")
                    .and_then(Value::as_str)
                    .unwrap_or("plugin")
                    .to_string(),
                url: url.to_string(),
                format,
                codec: item
                    .get("codec")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                headers,
                expires_at_ms: item.get("expires_at_ms").and_then(Value::as_i64),
            });
        }
        if lines.is_empty() {
            return Err(PrismError::Plugin(
                "getPlayResolution returned no valid http(s) stream lines".to_string(),
            ));
        }
        let qualities = obj
            .get("qualities")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|q| {
                        let id = q.get("id").and_then(Value::as_str)?.to_string();
                        let label = q
                            .get("label")
                            .and_then(Value::as_str)
                            .unwrap_or(&id)
                            .to_string();
                        Some(PlayQuality {
                            id,
                            label,
                            sort_order: q.get("sort_order").and_then(Value::as_i64).unwrap_or(0)
                                as i32,
                            codec: q
                                .get("codec")
                                .and_then(Value::as_str)
                                .map(ToString::to_string),
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| {
                vec![PlayQuality {
                    id: "default".to_string(),
                    label: "原画".to_string(),
                    sort_order: 100,
                    codec: None,
                }]
            });
        let applied_quality_id = obj
            .get("applied_quality_id")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .or_else(|| qualities.first().map(|q| q.id.clone()))
            .unwrap_or_default();

        Ok(PlayResolution {
            platform_id: plugin_id.to_string(),
            room_id: room_id.to_string(),
            applied_quality_id,
            qualities,
            lines,
        })
    }
}

impl Drop for JsPluginRuntime {
    fn drop(&mut self) {
        let _ = self.tx.send(JsCmd::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn event_loop(
    rx: Receiver<JsCmd>,
    http: Arc<StealthTlsClient>,
    rt_handle: Handle,
    limits: JsPluginLimits,
) {
    let mut loaded: HashMap<String, VerifiedPlugin> = HashMap::new();
    while let Ok(cmd) = rx.recv() {
        match cmd {
            JsCmd::Register { plugin, reply } => {
                loaded.insert(plugin.manifest.id.clone(), *plugin);
                let _ = reply.send(Ok(()));
            }
            JsCmd::Unregister { plugin_id, reply } => {
                let removed = loaded.remove(&plugin_id).is_some();
                let _ = reply.send(removed);
            }
            JsCmd::List { reply } => {
                let list = loaded.values().map(|p| p.manifest.clone()).collect();
                let _ = reply.send(list);
            }
            JsCmd::CallJson {
                plugin_id,
                call_expr,
                session_cookie,
                reply,
            } => {
                let res = match loaded.get(&plugin_id) {
                    Some(plugin) => eval_plugin_call(
                        plugin,
                        &call_expr,
                        session_cookie.as_deref(),
                        &http,
                        &rt_handle,
                        limits,
                    ),
                    None => Err(PrismError::Plugin(format!(
                        "plugin `{plugin_id}` is not registered in QuickJS runtime"
                    ))),
                };
                let _ = reply.send(res);
            }
            JsCmd::Shutdown => break,
        }
    }
}

fn eval_plugin_call(
    plugin: &VerifiedPlugin,
    call_expr: &str,
    session_cookie: Option<&str>,
    http: &Arc<StealthTlsClient>,
    rt_handle: &Handle,
    limits: JsPluginLimits,
) -> PrismResult<Value> {
    let runtime = Runtime::new()
        .map_err(|e| PrismError::Plugin(format!("QuickJS runtime init failed: {e}")))?;
    runtime.set_memory_limit(limits.memory_limit_bytes);
    runtime.set_max_stack_size(limits.max_stack_bytes);
    let start = Instant::now();
    let deadline = limits.exec_timeout;
    runtime.set_interrupt_handler(Some(Box::new(move || start.elapsed() > deadline)));

    let context = Context::full(&runtime)
        .map_err(|e| PrismError::Plugin(format!("QuickJS context init failed: {e}")))?;

    let plugin_id = plugin.manifest.id.clone();
    let allowed_hosts = plugin.manifest.allowed_hosts.clone();
    let cookie_domains = plugin
        .manifest
        .auth_spec
        .as_ref()
        .map(|s| s.cookie_domains.clone())
        .unwrap_or_default();
    let clean_cookie = session_cookie
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0)))
        .map(ToString::to_string);
    let http_client = Arc::clone(http);
    let handle = rt_handle.clone();
    let req_counter = Arc::new(AtomicUsize::new(0));
    let req_cap = limits.max_http_requests_per_call;

    let raw_json: String = context.with(|ctx| -> PrismResult<String> {
        let host_fetch = Function::new(
            ctx.clone(),
            move |method: String, url: String, headers_json: String, body: String| -> String {
                let idx = req_counter.fetch_add(1, Ordering::Relaxed);
                if idx >= req_cap {
                    return json!({
                        "ok": false,
                        "error": format!("plugin HTTP request cap exceeded ({req_cap})")
                    })
                    .to_string();
                }
                match execute_sandbox_http(
                    &plugin_id,
                    &allowed_hosts,
                    &cookie_domains,
                    clean_cookie.as_deref(),
                    &http_client,
                    &handle,
                    &method,
                    &url,
                    &headers_json,
                    &body,
                ) {
                    Ok(v) => v.to_string(),
                    Err(err) => json!({ "ok": false, "error": err.to_string() }).to_string(),
                }
            },
        )
        .map_err(|e| PrismError::Plugin(format!("QuickJS host bridge bind failed: {e}")))?;

        ctx.globals()
            .set("__prism_http_request", host_fetch)
            .map_err(|e| PrismError::Plugin(format!("QuickJS global bind failed: {e}")))?;

        ctx.eval::<(), _>(JS_BOOTSTRAP)
            .map_err(|e| map_js_err(&plugin.manifest.id, "bootstrap", e, &ctx))?;

        ctx.eval::<(), _>(plugin.script_source.as_str())
            .map_err(|e| map_js_err(&plugin.manifest.id, "load", e, &ctx))?;

        let wrapper = format!("JSON.stringify({call_expr})");
        ctx.eval::<String, _>(wrapper.as_str())
            .map_err(|e| map_js_err(&plugin.manifest.id, "call", e, &ctx))
    })?;

    serde_json::from_str(&raw_json).map_err(|e| {
        PrismError::Plugin(format!(
            "plugin `{}` returned non-JSON: {e}",
            plugin.manifest.id
        ))
    })
}

fn map_js_err(
    plugin_id: &str,
    stage: &str,
    err: rquickjs::Error,
    ctx: &rquickjs::Ctx<'_>,
) -> PrismError {
    let detail = if err.is_exception() {
        let caught = ctx.catch();
        caught
            .as_exception()
            .and_then(|ex| ex.message())
            .unwrap_or_else(|| format!("{caught:?}"))
    } else {
        err.to_string()
    };
    PrismError::Plugin(format!("plugin `{plugin_id}` JS {stage} error: {detail}"))
}

fn should_inject_cookie(parsed: &Url, allowed_hosts: &[String], cookie_domains: &[String]) -> bool {
    if parsed.scheme() != "https" || cookie_domains.is_empty() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    allowed_hosts
        .iter()
        .any(|pat| host_matches_allowlist(host, pat))
        && cookie_domains
            .iter()
            .any(|dom| host_matches_allowlist(host, dom))
}

#[allow(clippy::too_many_arguments)]
fn execute_sandbox_http(
    plugin_id: &str,
    allowed_hosts: &[String],
    cookie_domains: &[String],
    session_cookie: Option<&str>,
    http: &StealthTlsClient,
    rt_handle: &Handle,
    method_str: &str,
    url: &str,
    headers_json: &str,
    body: &str,
) -> PrismResult<Value> {
    let parsed =
        Url::parse(url).map_err(|e| PrismError::Plugin(format!("invalid plugin HTTP URL: {e}")))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| PrismError::Plugin("plugin HTTP URL missing host".to_string()))?;
    if !allowed_hosts
        .iter()
        .any(|pat| host_matches_allowlist(host, pat))
    {
        return Err(PrismError::SecurityPolicy(format!(
            "plugin `{plugin_id}` blocked from accessing unallowed host `{host}`"
        )));
    }
    let method = Method::from_bytes(method_str.trim().to_ascii_uppercase().as_bytes())
        .map_err(|_| PrismError::Plugin(format!("unsupported HTTP method `{method_str}`")))?;
    let mut headers = HashMap::new();
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(headers_json) {
        for (k, v) in map {
            if let Some(vs) = v.as_str() {
                headers.insert(k, vs.to_string());
            }
        }
    }
    // Vault session cookies are never exposed to JS; inject only under HTTPS + dual allowlist.
    if let Some(cookie_val) = session_cookie {
        if should_inject_cookie(&parsed, allowed_hosts, cookie_domains) {
            headers.retain(|k, _| !k.eq_ignore_ascii_case("cookie"));
            headers.insert("cookie".to_string(), cookie_val.to_string());
        }
    }
    let body_opt = if body.is_empty() {
        None
    } else {
        Some(Bytes::from(body.to_owned()))
    };
    let resp = rt_handle.block_on(http.send_request_full(
        method,
        url,
        &headers,
        body_opt,
        plugin_id,
        NetworkMode::Direct,
    ))?;
    let text = String::from_utf8_lossy(&resp.body).into_owned();
    Ok(json!({
        "ok": resp.status < 400,
        "status": resp.status,
        "body": text,
        "error": if resp.status >= 400 { format!("HTTP {}", resp.status) } else { String::new() }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verify::{compute_script_sha256_hex, verify_plugin_bundle, PluginVerifyOptions};
    use prism_core_types::ContentFilterPolicy;
    use prism_net::ssrf::OutboundPolicy;
    use prism_net::tls_client::ProxyConfig;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn make_verified(id: &str, allowed_hosts: Vec<&str>, script: &str) -> VerifiedPlugin {
        let bytes = script.as_bytes();
        let manifest = PluginManifest {
            id: id.to_string(),
            name: id.to_string(),
            version: "1.0.0".to_string(),
            author: "Test".to_string(),
            domains: vec![ContentDomain::MusicPerformance],
            content_rating: ContentRating::General,
            allowed_hosts: allowed_hosts.into_iter().map(ToString::to_string).collect(),
            auth_spec: None,
            script_sha256_hex: compute_script_sha256_hex(bytes),
            signature_hex: String::new(),
        };
        verify_plugin_bundle(
            manifest,
            bytes,
            &PluginVerifyOptions {
                trusted_pubkeys_hex: vec![],
                allow_unsigned_local_dev: true,
            },
            &ContentFilterPolicy::default(),
            false,
        )
        .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quickjs_executes_allowed_http_and_enforces_allowlist_and_ssrf() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await.unwrap();
                let body = r#"{"title":"QuickJS Live","host":"SingerX","live":true,"hls":"https://cdn.example.org/out.m3u8"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let script = format!(
            r#"
            globalThis.getRoomInfo = function(roomId) {{
                const d = prism.fetchJson("http://127.0.0.1:{port}/room/" + roomId);
                return {{ title: d.title, creator_name: d.host, is_live: d.live, content_rating: "general" }};
            }};
            globalThis.getPlayResolution = function(roomId) {{
                const d = prism.fetchJson("http://127.0.0.1:{port}/play/" + roomId);
                return {{
                    applied_quality_id: "src",
                    qualities: [{{ id: "src", label: "原画", sort_order: 100 }}],
                    lines: [{{ line_id: "main", url: d.hls, format: "hls" }}]
                }};
            }};
            globalThis.hitEvil = function() {{
                return prism.fetchText("https://evil.example.net/steal");
            }};
            "#
        );

        let rt = Handle::current();
        let loopback = Arc::new(
            StealthTlsClient::new(ProxyConfig {
                outbound_policy: OutboundPolicy::AllowLoopback,
                ..ProxyConfig::default()
            })
            .unwrap(),
        );
        let runtime =
            JsPluginRuntime::spawn(loopback, rt.clone(), JsPluginLimits::default()).unwrap();
        runtime
            .register(make_verified("dev.js", vec!["127.0.0.1"], &script))
            .unwrap();

        let snap = runtime.fetch_room_info("dev.js", "room1").unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.title, "QuickJS Live");
        assert_eq!(snap.creator_name, "SingerX");

        let play = runtime.fetch_play_resolution("dev.js", "room1").unwrap();
        assert_eq!(play.lines[0].format, StreamFormat::Hls);
        assert_eq!(play.lines[0].url, "https://cdn.example.org/out.m3u8");

        // Disallowed host rejected
        let err = runtime
            .call_json("dev.js", "globalThis.hitEvil()")
            .unwrap_err();
        assert!(err.to_string().contains("unallowed host"));

        // StrictSsrf blocks loopback even when listed in allowed_hosts
        let strict = Arc::new(StealthTlsClient::new(ProxyConfig::default()).unwrap());
        let strict_rt = JsPluginRuntime::spawn(strict, rt, JsPluginLimits::default()).unwrap();
        strict_rt
            .register(make_verified("dev.js", vec!["127.0.0.1"], &script))
            .unwrap();
        let err = strict_rt.fetch_room_info("dev.js", "room1").unwrap_err();
        assert!(err.to_string().contains("SSRF") || err.to_string().contains("blocked"));

        srv.await.unwrap();
    }

    #[tokio::test]
    async fn quickjs_interrupts_infinite_loops_and_caps_memory_and_requests() {
        let http = Arc::new(StealthTlsClient::new(ProxyConfig::default()).unwrap());
        let rt = JsPluginRuntime::spawn(
            http,
            Handle::current(),
            JsPluginLimits {
                memory_limit_bytes: 2 * 1024 * 1024,
                max_stack_bytes: 256 * 1024,
                exec_timeout: Duration::from_millis(200),
                max_http_requests_per_call: 2,
            },
        )
        .unwrap();

        rt.register(make_verified(
            "dev.bad",
            vec!["blocked.example"],
            r#"
            globalThis.spin = function() { while (true) {} };
            globalThis.oom = function() {
                const a = [];
                for (let i = 0; i < 1000000; i++) a.push("x".repeat(1024));
                return a.length;
            };
            globalThis.spamHttp = function() {
                let hits = 0;
                for (let i = 0; i < 5; i++) {
                    try { prism.fetchText("https://blocked.example/" + i); }
                    catch (e) { if (String(e).includes("cap exceeded")) return hits; hits++; }
                }
                return hits;
            };
            "#,
        ))
        .unwrap();

        let spin_err = rt.call_json("dev.bad", "globalThis.spin()").unwrap_err();
        assert!(matches!(spin_err, PrismError::Plugin(_)));

        let oom_err = rt.call_json("dev.bad", "globalThis.oom()").unwrap_err();
        assert!(matches!(oom_err, PrismError::Plugin(_)));

        let hits = rt.call_json("dev.bad", "globalThis.spamHttp()").unwrap();
        assert_eq!(hits.as_i64(), Some(2));
    }

    #[test]
    fn cookie_injection_requires_https_and_dual_domain_allowlist() {
        let allowed = vec!["api.example.com".to_string(), "cdn.example.org".to_string()];
        let cookie_domains = vec!["example.com".to_string()];
        assert!(should_inject_cookie(
            &Url::parse("https://api.example.com/v1/room").unwrap(),
            &allowed,
            &cookie_domains
        ));
        // Plaintext HTTP must never receive vault cookies.
        assert!(!should_inject_cookie(
            &Url::parse("http://api.example.com/v1/room").unwrap(),
            &allowed,
            &cookie_domains
        ));
        // Allowed CDN host outside auth_spec.cookie_domains must not receive cookies.
        assert!(!should_inject_cookie(
            &Url::parse("https://cdn.example.org/hls/1.m3u8").unwrap(),
            &allowed,
            &cookie_domains
        ));
        // Empty auth_spec.cookie_domains never injects cookies.
        assert!(!should_inject_cookie(
            &Url::parse("https://api.example.com/v1/room").unwrap(),
            &allowed,
            &[]
        ));
    }
}
