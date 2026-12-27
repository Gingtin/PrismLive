//! Niconico Live (ニコニコ生放送) adapter: `recent/v1/programs`, `search/v1/programs`,
//! watch-page `embedded-data` extraction, seat WebSocket negotiation (`startWatching` ->
//! HLS grant + NDGR `messageServer.viewUri`), and Cookie support.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use parking_lot::{Mutex, RwLock};
use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::ssrf::{validate_outbound_url_with_policy, OutboundPolicy};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::{json, Value};
use tokio::sync::oneshot;
use tokio_tungstenite::connect_async_with_config;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use url::Url;

use crate::crypto::percent_encode_component;
use crate::{DomainClassifier, LiveSite};

pub const NICO_ORIGIN: &str = "https://live.nicovideo.jp";
pub const NICO_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

fn is_program_id(s: &str) -> bool {
    s.starts_with("lv") && s.len() > 2 && s[2..].bytes().all(|b| b.is_ascii_digit())
}

fn headers(cookie: &str) -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), NICO_UA.to_string());
    h.insert("referer".to_string(), format!("{NICO_ORIGIN}/"));
    if !cookie.trim().is_empty() {
        h.insert("cookie".to_string(), cookie.trim().to_string());
    }
    h
}

fn parse_program_card(row: &Value, is_search: bool) -> Option<RoomSnapshot> {
    let id = row
        .get(if is_search { "nicoliveProgramId" } else { "id" })
        .and_then(Value::as_str)?;
    if !is_program_id(id) {
        return None;
    }
    let title = row
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or(id)
        .to_string();
    let provider = row.get(if is_search {
        "supplier"
    } else {
        "programProvider"
    });
    let social = row.get("socialGroup");
    let creator_name = provider
        .and_then(|p| p.get("name"))
        .or_else(|| social.and_then(|s| s.get("name")))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let cover_url = row
        .get("listingThumbnail")
        .or_else(|| row.get("flippedListingThumbnail"))
        .or_else(|| provider.and_then(|p| p.get("icon")))
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("https://"))
        .map(ToString::to_string);
    let is_paid = row
        .get("isPayProgram")
        .or_else(|| row.get("payment"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut metadata = BTreeMap::new();
    if is_paid {
        metadata.insert("restriction".to_string(), "paid".to_string());
    }
    Some(RoomSnapshot {
        platform_id: "niconico".to_string(),
        room_id: id.to_string(),
        title: title.clone(),
        creator_name,
        cover_url,
        is_live: true,
        domain: DomainClassifier::classify("", &[title]),
        aspect: AspectProfile::Landscape16x9,
        language: Some("ja".to_string()),
        content_rating: ContentRating::General,
        tags: vec![],
        metadata,
    })
}

#[derive(Debug, Clone)]
pub struct NiconicoCookie {
    pub name: String,
    pub value: String,
    pub path: String,
}

#[derive(Debug, Clone, Default)]
pub struct NiconicoSeatGrant {
    pub keep_interval_sec: Option<u64>,
    pub stream_uri: Option<String>,
    pub available_qualities: Vec<String>,
    pub cookies: Vec<NiconicoCookie>,
    pub message_server_uri: Option<String>,
}

impl NiconicoSeatGrant {
    pub fn cookie_header_for(&self, target_url: &str) -> Option<String> {
        let parsed = Url::parse(target_url).ok()?;
        let path = parsed.path();
        let mut matched: Vec<&NiconicoCookie> = self
            .cookies
            .iter()
            .filter(|c| {
                path == c.path
                    || (path.starts_with(&c.path)
                        && (c.path.ends_with('/') || path[c.path.len()..].starts_with('/')))
            })
            .collect();
        matched.sort_by_key(|a| std::cmp::Reverse(a.path.len()));
        if matched.is_empty() {
            return None;
        }
        Some(
            matched
                .into_iter()
                .map(|c| format!("{}={}", c.name, c.value))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }
}

pub enum SeatFrameAction {
    Ping,
    KeepSeat(u64),
    Stream {
        uri: String,
        available_qualities: Vec<String>,
        cookies: Vec<NiconicoCookie>,
    },
    MessageServer(String),
    Error(PrismError),
    Disconnect(String),
    Ignore,
}

fn is_valid_seat_socket(raw: &str) -> bool {
    let Ok(uri) = Url::parse(raw) else {
        return false;
    };
    let host_ok = uri
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("a.live2.nicovideo.jp"));
    let path = uri.path();
    let tail = path
        .strip_prefix("/unama/wsapi/v2/watch/")
        .or_else(|| path.strip_prefix("/wsapi/v2/watch/"));
    uri.scheme() == "wss"
        && host_ok
        && uri.username().is_empty()
        && uri.port().is_none()
        && uri.fragment().is_none()
        && tail.is_some_and(|t| {
            !t.is_empty() && !t.starts_with('0') && t.bytes().all(|b| b.is_ascii_digit())
        })
}

fn is_valid_ndgr_uri(raw: &str) -> bool {
    let Ok(uri) = Url::parse(raw) else {
        return false;
    };
    let host = uri.host_str().unwrap_or("").to_ascii_lowercase();
    uri.scheme() == "https"
        && (host == "nicovideo.jp" || host.ends_with(".nicovideo.jp"))
        && uri.username().is_empty()
        && uri.port().is_none()
        && uri.fragment().is_none()
}

pub fn append_frontend_id(raw_ws: &str, frontend_id: Option<u64>) -> Option<String> {
    if !is_valid_seat_socket(raw_ws) {
        return None;
    }
    let Some(fid) = frontend_id.filter(|&v| (1..=9999).contains(&v)) else {
        return Some(raw_ws.to_string());
    };
    let mut uri = Url::parse(raw_ws).ok()?;
    let kept: Vec<(String, String)> = uri
        .query_pairs()
        .filter(|(k, _)| k != "frontend_id")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    uri.query_pairs_mut().clear();
    for (k, v) in kept {
        uri.query_pairs_mut().append_pair(&k, &v);
    }
    uri.query_pairs_mut()
        .append_pair("frontend_id", &fid.to_string());
    Some(uri.to_string())
}

pub fn parse_seat_frame(text: &str) -> SeatFrameAction {
    let Ok(msg) = serde_json::from_str::<Value>(text) else {
        return SeatFrameAction::Ignore;
    };
    let Some(kind) = msg.get("type").and_then(Value::as_str) else {
        return SeatFrameAction::Ignore;
    };
    let data = msg.get("data").unwrap_or(&Value::Null);
    match kind {
        "ping" => SeatFrameAction::Ping,
        "seat" => {
            if let Some(secs) = data
                .get("keepIntervalSec")
                .and_then(Value::as_u64)
                .filter(|&s| (1..=300).contains(&s))
            {
                SeatFrameAction::KeepSeat(secs)
            } else {
                SeatFrameAction::Ignore
            }
        }
        "stream" => {
            let Some(uri) = data.get("uri").and_then(Value::as_str).filter(|s| {
                s.starts_with("https://livedelivery.dlive.nicovideo.jp/hls/playlists/")
            }) else {
                return SeatFrameAction::Ignore;
            };
            let available_qualities = data
                .get("availableQualities")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let cookies = data
                .get("cookies")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|c| {
                            let name = c.get("name").and_then(Value::as_str)?.trim();
                            let value = c.get("value").and_then(Value::as_str)?;
                            let path = c.get("path").and_then(Value::as_str)?.trim();
                            let domain = c.get("domain").and_then(Value::as_str).unwrap_or("");
                            if name.is_empty()
                                || name.starts_with("__Host-")
                                || !path.starts_with("/hls/")
                                || (domain != "nicovideo.jp" && !domain.ends_with(".nicovideo.jp"))
                                || value.contains([';', '"', '\\', '\r', '\n'])
                            {
                                return None;
                            }
                            Some(NiconicoCookie {
                                name: name.to_string(),
                                value: value.to_string(),
                                path: path.to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            SeatFrameAction::Stream {
                uri: uri.to_string(),
                available_qualities,
                cookies,
            }
        }
        "messageServer" => {
            if let Some(view_uri) = data
                .get("viewUri")
                .and_then(Value::as_str)
                .filter(|s| is_valid_ndgr_uri(s))
            {
                SeatFrameAction::MessageServer(view_uri.to_string())
            } else {
                SeatFrameAction::Ignore
            }
        }
        "error" => {
            let code = data
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let err = match code {
                "NO_PERMISSION" | "NOT_PLAYABLE" | "TICKET_REQUIRED" => {
                    PrismError::NeedsLogin(format!("niconico seat error `{code}`"))
                }
                "TOO_MANY_CONNECTIONS" | "CONNECT_ERROR" => {
                    PrismError::RateLimited(format!("niconico seat error `{code}`"))
                }
                _ => PrismError::StreamUnavailable(format!("niconico seat error `{code}`")),
            };
            SeatFrameAction::Error(err)
        }
        "disconnect" => {
            let reason = data
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("DISCONNECTED");
            SeatFrameAction::Disconnect(reason.to_string())
        }
        _ => SeatFrameAction::Ignore,
    }
}

pub fn parse_watch_embedded_data(
    html: &str,
    room_id: &str,
) -> PrismResult<(RoomSnapshot, Option<String>)> {
    let marker = "id=\"embedded-data\"";
    let pos = html.find(marker).ok_or_else(|| PrismError::Parse {
        platform: "niconico".to_string(),
        message: "watch page missing embedded-data".to_string(),
    })?;
    let after = &html[pos..];
    let dp_pos = after
        .find("data-props=\"")
        .ok_or_else(|| PrismError::Parse {
            platform: "niconico".to_string(),
            message: "embedded-data missing data-props".to_string(),
        })?;
    let val_start = &after[dp_pos + "data-props=\"".len()..];
    let end_q = val_start.find('"').ok_or_else(|| PrismError::Parse {
        platform: "niconico".to_string(),
        message: "unterminated data-props".to_string(),
    })?;
    let decoded = val_start[..end_q]
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    let props: Value = serde_json::from_str(&decoded).map_err(|e| PrismError::Parse {
        platform: "niconico".to_string(),
        message: format!("data-props invalid json: {e}"),
    })?;
    let prog = props.get("program").unwrap_or(&Value::Null);
    let title = prog
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or(room_id)
        .to_string();
    let creator_name = prog
        .get("supplier")
        .and_then(|s| s.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let status = prog.get("status").and_then(Value::as_str).unwrap_or("");
    let is_live = status == "ON_AIR";
    let site = props.get("site").unwrap_or(&Value::Null);
    let frontend_id = site.get("frontendId").and_then(Value::as_u64);
    let raw_ws = site
        .get("relive")
        .and_then(|r| r.get("webSocketUrl"))
        .and_then(Value::as_str);
    let ws_url = raw_ws.and_then(|w| append_frontend_id(w, frontend_id));

    let cond = props
        .get("programWatch")
        .and_then(|p| p.get("condition"))
        .unwrap_or(&Value::Null);
    let user_watch = props.get("userProgramWatch").unwrap_or(&Value::Null);
    let need_login = cond
        .get("needLogin")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let country_blocked = user_watch
        .get("isCountryRestrictionTarget")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let can_watch = user_watch
        .get("canWatch")
        .and_then(Value::as_bool)
        .unwrap_or(ws_url.is_some());
    let cover_url = prog
        .get("screenshot")
        .and_then(|s| s.get("urlSet"))
        .and_then(|u| {
            u.get("middle")
                .or_else(|| u.get("large"))
                .or_else(|| u.get("small"))
        })
        .or_else(|| {
            prog.get("thumbnail").and_then(|t| {
                t.get("huge")
                    .and_then(|h| h.get("s640x360"))
                    .or_else(|| t.get("large"))
            })
        })
        .or_else(|| prog.get("pictureUrl"))
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("https://"))
        .map(ToString::to_string);

    let mut metadata = BTreeMap::new();
    if let Some(ref w) = ws_url {
        metadata.insert("has_watch_ws".to_string(), (!w.is_empty()).to_string());
    }
    if country_blocked {
        metadata.insert("restriction".to_string(), "region_blocked".to_string());
    } else if need_login || !can_watch {
        metadata.insert("restriction".to_string(), "needs_login".to_string());
    }
    Ok((
        RoomSnapshot {
            platform_id: "niconico".to_string(),
            room_id: prog
                .get("nicoliveProgramId")
                .and_then(Value::as_str)
                .unwrap_or(room_id)
                .to_string(),
            title: title.clone(),
            creator_name,
            cover_url,
            is_live,
            domain: DomainClassifier::classify("", &[title]),
            aspect: AspectProfile::Landscape16x9,
            language: Some("ja".to_string()),
            content_rating: ContentRating::General,
            tags: vec![],
            metadata,
        },
        ws_url,
    ))
}

type NicoWs = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

/// Long-lived seat WebSocket handle keeping `keepSeat` and `ping`/`pong` alive so
/// Niconico's HLS master/playlists/segments do not expire with HTTP 403.
pub struct NiconicoSeatHandle {
    pub program_id: String,
    grant: Arc<RwLock<NiconicoSeatGrant>>,
    alive: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<String>>>,
    stop_tx: Option<oneshot::Sender<()>>,
}

impl NiconicoSeatHandle {
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().clone()
    }

    pub fn current_grant(&self) -> NiconicoSeatGrant {
        self.grant.read().clone()
    }

    pub fn grant_handle(&self) -> Arc<RwLock<NiconicoSeatGrant>> {
        Arc::clone(&self.grant)
    }

    pub fn message_server_uri(&self) -> Option<String> {
        self.grant.read().message_server_uri.clone()
    }

    pub fn play_resolution(&self, quality_id: Option<&str>) -> PrismResult<PlayResolution> {
        let g = self.grant.read().clone();
        build_play_resolution(&self.program_id, &g, quality_id)
    }

    pub fn stop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for NiconicoSeatHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn build_play_resolution(
    program_id: &str,
    grant: &NiconicoSeatGrant,
    quality_id: Option<&str>,
) -> PrismResult<PlayResolution> {
    let stream_uri = grant.stream_uri.clone().ok_or_else(|| {
        PrismError::StreamUnavailable(format!(
            "niconico seat WS returned no HLS stream URI for `{program_id}`"
        ))
    })?;
    let mut play_headers = BTreeMap::new();
    play_headers.insert("origin".to_string(), NICO_ORIGIN.to_string());
    play_headers.insert("referer".to_string(), format!("{NICO_ORIGIN}/"));
    play_headers.insert("user-agent".to_string(), NICO_UA.to_string());
    if let Some(media_ck) = grant.cookie_header_for(&stream_uri) {
        play_headers.insert("cookie".to_string(), media_ck);
    }
    let qualities = if grant.available_qualities.is_empty() {
        vec![PlayQuality {
            id: "abr".to_string(),
            label: "自动 (ABR)".to_string(),
            sort_order: 100,
            codec: None,
        }]
    } else {
        grant
            .available_qualities
            .iter()
            .enumerate()
            .map(|(i, q)| PlayQuality {
                id: q.clone(),
                label: q.clone(),
                sort_order: (100 - i as i32).max(1),
                codec: None,
            })
            .collect()
    };
    let applied = quality_id
        .filter(|q| qualities.iter().any(|x| x.id == *q))
        .map(ToString::to_string)
        .unwrap_or_else(|| qualities[0].id.clone());
    Ok(PlayResolution {
        platform_id: "niconico".to_string(),
        room_id: program_id.to_string(),
        applied_quality_id: applied,
        qualities,
        lines: vec![PlayLine {
            line_id: "nico-hls".to_string(),
            url: stream_uri,
            format: StreamFormat::Hls,
            codec: None,
            headers: play_headers,
            expires_at_ms: None,
        }],
    })
}

async fn open_seat_connection(
    ws_url: &str,
    cookie: &str,
    want_message_server: bool,
) -> PrismResult<(
    NiconicoSeatGrant,
    futures_util::stream::SplitSink<NicoWs, Message>,
    futures_util::stream::SplitStream<NicoWs>,
)> {
    validate_outbound_url_with_policy(ws_url, OutboundPolicy::StrictSsrf)?;
    let mut req = ws_url
        .into_client_request()
        .map_err(|e| PrismError::Network(format!("niconico seat ws request error: {e}")))?;
    req.headers_mut().insert(
        HeaderName::from_static("origin"),
        HeaderValue::from_static(NICO_ORIGIN),
    );
    if let Ok(ua) = HeaderValue::from_str(NICO_UA) {
        req.headers_mut()
            .insert(HeaderName::from_static("user-agent"), ua);
    }
    if !cookie.trim().is_empty() {
        if let Ok(ck) = HeaderValue::from_str(cookie.trim()) {
            req.headers_mut()
                .insert(HeaderName::from_static("cookie"), ck);
        }
    }

    let (ws_stream, _) = tokio::time::timeout(
        Duration::from_secs(12),
        connect_async_with_config(req, None, false),
    )
    .await
    .map_err(|_| PrismError::Network("niconico seat ws connect timeout".to_string()))?
    .map_err(|e| PrismError::Network(format!("niconico seat ws failed: {e}")))?;
    let (mut sink, mut stream) = ws_stream.split();

    let start_watching = json!({
        "type": "startWatching",
        "data": {
            "stream": {
                "quality": "abr",
                "protocol": "hls",
                "latency": "high",
                "chasePlay": false
            },
            "room": {
                "protocol": "webSocket",
                "commentable": false
            },
            "reconnect": false
        }
    })
    .to_string();
    let get_akashic = json!({
        "type": "getAkashic",
        "data": { "chasePlay": false }
    })
    .to_string();

    sink.send(Message::Text(start_watching.into()))
        .await
        .map_err(|e| PrismError::Network(format!("niconico startWatching failed: {e}")))?;
    sink.send(Message::Text(get_akashic.into()))
        .await
        .map_err(|e| PrismError::Network(format!("niconico getAkashic failed: {e}")))?;

    let mut grant = NiconicoSeatGrant::default();
    let mut ready_at: Option<tokio::time::Instant> = None;

    let res = tokio::time::timeout(Duration::from_secs(12), async {
        while let Some(msg_res) = stream.next().await {
            let msg = msg_res
                .map_err(|e| PrismError::Network(format!("niconico seat read error: {e}")))?;
            let Message::Text(text) = msg else {
                continue;
            };
            match parse_seat_frame(text.as_str()) {
                SeatFrameAction::Ping => {
                    let _ = sink.send(Message::Text(r#"{"type":"pong"}"#.into())).await;
                    if grant.keep_interval_sec.is_some() {
                        let _ = sink
                            .send(Message::Text(r#"{"type":"keepSeat"}"#.into()))
                            .await;
                    }
                }
                SeatFrameAction::KeepSeat(secs) => {
                    grant.keep_interval_sec = Some(secs);
                }
                SeatFrameAction::Stream {
                    uri,
                    available_qualities,
                    cookies,
                } => {
                    grant.stream_uri = Some(uri);
                    grant.available_qualities = available_qualities;
                    grant.cookies = cookies;
                }
                SeatFrameAction::MessageServer(view_uri) => {
                    grant.message_server_uri = Some(view_uri);
                }
                SeatFrameAction::Error(err) => return Err(err),
                SeatFrameAction::Disconnect(reason) => {
                    return Err(PrismError::StreamUnavailable(format!(
                        "niconico seat disconnected: {reason}"
                    )));
                }
                SeatFrameAction::Ignore => {}
            }
            let base_ready = grant.keep_interval_sec.is_some() && grant.stream_uri.is_some();
            if base_ready && (!want_message_server || grant.message_server_uri.is_some()) {
                return Ok(());
            }
            if base_ready {
                if let Some(t) = ready_at {
                    if tokio::time::Instant::now() >= t {
                        return Ok(());
                    }
                } else {
                    ready_at = Some(tokio::time::Instant::now() + Duration::from_millis(1200));
                }
            }
        }
        if grant.stream_uri.is_some() || grant.message_server_uri.is_some() {
            Ok(())
        } else {
            Err(PrismError::Network(
                "niconico seat closed before stream/messageServer grant".to_string(),
            ))
        }
    })
    .await;

    match res {
        Ok(Ok(())) => Ok((grant, sink, stream)),
        Ok(Err(e)) => {
            let _ = sink.close().await;
            Err(e)
        }
        Err(_) => {
            if grant.stream_uri.is_some() || grant.message_server_uri.is_some() {
                Ok((grant, sink, stream))
            } else {
                let _ = sink.close().await;
                Err(PrismError::Network(
                    "niconico seat negotiation timeout".to_string(),
                ))
            }
        }
    }
}

async fn negotiate_seat_grant(
    ws_url: &str,
    cookie: &str,
    want_message_server: bool,
) -> PrismResult<NiconicoSeatGrant> {
    let (grant, mut sink, _stream) =
        open_seat_connection(ws_url, cookie, want_message_server).await?;
    let _ = sink.close().await;
    Ok(grant)
}

pub struct NiconicoAdapter {
    client: Arc<StealthTlsClient>,
    origin_base: String,
}

impl NiconicoAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            origin_base: NICO_ORIGIN.to_string(),
        }
    }

    async fn fetch_watch_page(
        &self,
        room_id: &str,
        cookie: &str,
    ) -> PrismResult<(RoomSnapshot, Option<String>)> {
        let id = NiconicoSite.parse_room_id(room_id)?;
        let url = format!("{}/watch/{id}", self.origin_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(cookie),
                None,
                "niconico",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        if resp.status == 404 {
            return Err(PrismError::NotFound(format!(
                "niconico program `{id}` not found"
            )));
        }
        let html = String::from_utf8_lossy(&resp.body);
        parse_watch_embedded_data(&html, &id)
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        Ok(self
            .fetch_watch_page(room_id, cookie.unwrap_or(""))
            .await?
            .0)
    }

    /// Opens a long-lived Niconico watching seat keeping `keepSeat` and `pong` alive
    /// until the returned [`NiconicoSeatHandle`] is stopped or dropped.
    pub async fn open_seat_handle(
        &self,
        room_id: &str,
        cookie: Option<&str>,
        want_message_server: bool,
    ) -> PrismResult<NiconicoSeatHandle> {
        let ck = cookie.unwrap_or("");
        let (snap, ws_opt) = self.fetch_watch_page(room_id, ck).await?;
        if !snap.is_live {
            return Err(PrismError::StreamUnavailable(format!(
                "niconico program `{}` is not ON_AIR",
                snap.room_id
            )));
        }
        if snap.metadata.get("restriction").map(String::as_str) == Some("region_blocked") {
            return Err(PrismError::StreamUnavailable(format!(
                "niconico program `{}` is region restricted",
                snap.room_id
            )));
        }
        let ws_url = ws_opt.ok_or_else(|| {
            PrismError::NeedsLogin(format!(
                "niconico program `{}` requires session cookie or ticket to negotiate seat WS",
                snap.room_id
            ))
        })?;
        let (initial_grant, mut sink, mut stream) =
            open_seat_connection(&ws_url, ck, want_message_server).await?;
        let keep_secs = initial_grant.keep_interval_sec.unwrap_or(30).clamp(5, 300);
        let grant_arc = Arc::new(RwLock::new(initial_grant));
        let alive = Arc::new(AtomicBool::new(true));
        let last_error = Arc::new(Mutex::new(None));
        let (stop_tx, mut stop_rx) = oneshot::channel();

        let worker_grant = Arc::clone(&grant_arc);
        let worker_alive = Arc::clone(&alive);
        let worker_err = Arc::clone(&last_error);
        tokio::spawn(async move {
            let mut keep_iv = tokio::time::interval(Duration::from_secs(keep_secs));
            keep_iv.tick().await;
            loop {
                tokio::select! {
                    _ = &mut stop_rx => {
                        let _ = sink.close().await;
                        break;
                    }
                    _ = keep_iv.tick() => {
                        if let Err(e) = sink.send(Message::Text(r#"{"type":"keepSeat"}"#.into())).await {
                            *worker_err.lock() = Some(format!("niconico keepSeat failed: {e}"));
                            break;
                        }
                    }
                    msg_opt = stream.next() => {
                        let Some(msg_res) = msg_opt else {
                            *worker_err.lock() = Some("niconico seat closed by server".to_string());
                            break;
                        };
                        let Ok(msg) = msg_res else {
                            *worker_err.lock() = Some("niconico seat read error".to_string());
                            break;
                        };
                        match msg {
                            Message::Text(text) => match parse_seat_frame(text.as_str()) {
                                SeatFrameAction::Ping => {
                                    let _ = sink.send(Message::Text(r#"{"type":"pong"}"#.into())).await;
                                    let _ = sink.send(Message::Text(r#"{"type":"keepSeat"}"#.into())).await;
                                }
                                SeatFrameAction::KeepSeat(secs) => {
                                    worker_grant.write().keep_interval_sec = Some(secs);
                                }
                                SeatFrameAction::Stream { uri, available_qualities, cookies } => {
                                    let mut g = worker_grant.write();
                                    g.stream_uri = Some(uri);
                                    g.available_qualities = available_qualities;
                                    g.cookies = cookies;
                                }
                                SeatFrameAction::MessageServer(view_uri) => {
                                    worker_grant.write().message_server_uri = Some(view_uri);
                                }
                                SeatFrameAction::Error(err) => {
                                    *worker_err.lock() = Some(err.to_string());
                                    break;
                                }
                                SeatFrameAction::Disconnect(reason) => {
                                    *worker_err.lock() = Some(format!("niconico seat disconnected: {reason}"));
                                    break;
                                }
                                SeatFrameAction::Ignore => {}
                            },
                            Message::Ping(p) => {
                                let _ = sink.send(Message::Pong(p)).await;
                            }
                            Message::Close(_) => {
                                *worker_err.lock() = Some("niconico seat closed by peer".to_string());
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
            worker_alive.store(false, Ordering::Relaxed);
        });

        Ok(NiconicoSeatHandle {
            program_id: snap.room_id,
            grant: grant_arc,
            alive,
            last_error,
            stop_tx: Some(stop_tx),
        })
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let ck = cookie.unwrap_or("");
        let (snap, ws_opt) = self.fetch_watch_page(room_id, ck).await?;
        if !snap.is_live {
            return Err(PrismError::StreamUnavailable(format!(
                "niconico program `{}` is not ON_AIR",
                snap.room_id
            )));
        }
        if snap.metadata.get("restriction").map(String::as_str) == Some("region_blocked") {
            return Err(PrismError::StreamUnavailable(format!(
                "niconico program `{}` is region restricted",
                snap.room_id
            )));
        }
        let ws_url = ws_opt.ok_or_else(|| {
            PrismError::NeedsLogin(format!(
                "niconico program `{}` requires session cookie or ticket to negotiate seat WS",
                snap.room_id
            ))
        })?;
        let grant = negotiate_seat_grant(&ws_url, ck, false).await?;
        build_play_resolution(&snap.room_id, &grant, quality_id)
    }

    pub async fn fetch_popular(&self, page: u32) -> PrismResult<LiveRoomPage> {
        let offset = (page.max(1) - 1) * 40;
        let url = format!(
            "{}/front/api/pages/recent/v1/programs?tab=common&offset={offset}&sortOrder=recentDesc",
            self.origin_base
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(""),
                None,
                "niconico",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "niconico".to_string(),
            message: format!("recent/v1/programs invalid json: {e}"),
        })?;
        let rows = root
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = rows
            .iter()
            .filter_map(|r| parse_program_card(r, false))
            .collect();
        let total = root
            .get("meta")
            .and_then(|m| m.get("totalCount"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        Ok(LiveRoomPage {
            rooms,
            has_more: total > u64::from(page.max(1)) * 40,
        })
    }

    pub async fn search_rooms(&self, keyword: &str, page: u32) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            return Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            });
        }
        let url = format!(
            "{}/front/api/pages/search/v1/programs?keyword={}&status=ON_AIR&page={}",
            self.origin_base,
            percent_encode_component(trimmed),
            page.max(1)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(""),
                None,
                "niconico",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "niconico".to_string(),
            message: format!("search/v1/programs invalid json: {e}"),
        })?;
        let rows = root
            .get("data")
            .and_then(|d| d.get("programs"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = rows
            .iter()
            .filter_map(|r| parse_program_card(r, true))
            .collect();
        let has_more = !rooms.is_empty();
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let ck = cookie.unwrap_or("");
        let (snap, ws_opt) = self.fetch_watch_page(room_id, ck).await?;
        if !snap.is_live {
            return Err(PrismError::StreamUnavailable(format!(
                "niconico program `{}` is not ON_AIR",
                snap.room_id
            )));
        }
        let ws_url = ws_opt.ok_or_else(|| {
            PrismError::NeedsLogin(format!(
                "niconico room `{}` returned no watch webSocketUrl",
                snap.room_id
            ))
        })?;
        let grant = negotiate_seat_grant(&ws_url, ck, true).await?;
        let view_uri = grant.message_server_uri.ok_or_else(|| {
            PrismError::StreamUnavailable(format!(
                "niconico seat WS returned no NDGR messageServer.viewUri for `{}`",
                snap.room_id
            ))
        })?;
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), NICO_ORIGIN.to_string());
        h.insert("referer".to_string(), format!("{NICO_ORIGIN}/"));
        h.insert("user-agent".to_string(), NICO_UA.to_string());
        Ok(DanmakuEndpoint {
            platform_id: "niconico".to_string(),
            room_id: snap.room_id,
            urls: vec![view_uri],
            token: String::new(),
            uid: 0,
            buvid: String::new(),
            headers: h,
        })
    }
}

pub struct NiconicoSite;

impl LiveSite for NiconicoSite {
    fn platform_id(&self) -> &'static str {
        "niconico"
    }

    fn display_name(&self) -> &'static str {
        "niconico"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        if !parsed.host_str()?.eq_ignore_ascii_case("live.nicovideo.jp") {
            return None;
        }
        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["watch", id, ..] if is_program_id(id) => Some((*id).to_string()),
            _ => None,
        }
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim();
        if is_program_id(trimmed) {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "niconico".to_string(),
            message: format!("invalid niconico program id (expected lv...): `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_niconico_watch_embedded_data() {
        let html = r#"<script id="embedded-data" data-props="{&quot;program&quot;:{&quot;nicoliveProgramId&quot;:&quot;lv123456&quot;,&quot;title&quot;:&quot;Music&quot;,&quot;status&quot;:&quot;ON_AIR&quot;,&quot;supplier&quot;:{&quot;name&quot;:&quot;Host&quot;}},&quot;site&quot;:{&quot;frontendId&quot;:9,&quot;relive&quot;:{&quot;webSocketUrl&quot;:&quot;wss://a.live2.nicovideo.jp/wsapi/v2/watch/123456&quot;}}}"></script>"#;
        let (snap, ws) = parse_watch_embedded_data(html, "lv123456").unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.title, "Music");
        assert_eq!(
            ws.as_deref(),
            Some("wss://a.live2.nicovideo.jp/wsapi/v2/watch/123456?frontend_id=9")
        );

        assert!(matches!(
            parse_seat_frame(r#"{"type":"ping"}"#),
            SeatFrameAction::Ping
        ));
        assert!(matches!(
            parse_seat_frame(r#"{"type":"seat","data":{"keepIntervalSec":30}}"#),
            SeatFrameAction::KeepSeat(30)
        ));
        match parse_seat_frame(
            r#"{"type":"stream","data":{"uri":"https://livedelivery.dlive.nicovideo.jp/hls/playlists/abc/master.m3u8","availableQualities":["abr"],"cookies":[{"name":"c1","value":"v1","path":"/hls/playlists/abc/","domain":".nicovideo.jp"}]}}"#,
        ) {
            SeatFrameAction::Stream { uri, cookies, .. } => {
                let g = NiconicoSeatGrant {
                    stream_uri: Some(uri.clone()),
                    cookies,
                    ..NiconicoSeatGrant::default()
                };
                assert_eq!(g.cookie_header_for(&uri).as_deref(), Some("c1=v1"));
            }
            _ => panic!("expected Stream frame"),
        }
        assert!(matches!(
            parse_seat_frame(
                r#"{"type":"messageServer","data":{"viewUri":"https://mpn.live.nicovideo.jp/api/view/v4/1"}}"#
            ),
            SeatFrameAction::MessageServer(_)
        ));
        assert!(matches!(
            parse_seat_frame(r#"{"type":"error","data":{"code":"NO_PERMISSION"}}"#),
            SeatFrameAction::Error(PrismError::NeedsLogin(_))
        ));
    }
}
