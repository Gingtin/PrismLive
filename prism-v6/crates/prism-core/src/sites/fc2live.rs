//! FC2 Live full adapter: public + private-mode directories, Cookie/login support, memberApi,
//! control grant, live control WebSocket `get_hls_information`, and comment endpoint.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::ssrf::{validate_outbound_url_with_policy, OutboundPolicy};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::Value;
use tokio::sync::oneshot;
use tokio_tungstenite::connect_async_with_config;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use url::Url;

use crate::{DomainClassifier, LiveSite};

pub const FC2_ORIGIN: &str = "https://live.fc2.com";
pub const FC2_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

const TIER_QUALITIES: [(i64, &str, i32); 5] = [
    (50, "超清 3M（β）", 50),
    (40, "超清 2M", 40),
    (30, "高清", 30),
    (20, "标清", 20),
    (10, "流畅", 10),
];
const LOCALES: &[&str] = &[
    "en", "es", "de", "fr", "id", "ja", "ko", "pt", "ru", "th", "tw", "vi", "zh",
];

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn json_str_or_num(v: &Value) -> Option<String> {
    v.as_str()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| v.as_i64().map(|n| n.to_string()))
        .or_else(|| v.as_u64().map(|n| n.to_string()))
}

fn is_channel_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 12 && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
}

fn area_name(cat: i64) -> &'static str {
    match cat {
        1 => "闲聊",
        2 | 3 => "游戏 / 作业",
        4 => "视频",
        5 => "其他",
        9 => "音频",
        _ => "",
    }
}

fn api_headers(cookie: &str, referer: &str) -> HashMap<String, String> {
    let mut headers = HashMap::new();
    headers.insert("user-agent".to_string(), FC2_USER_AGENT.to_string());
    headers.insert(
        "accept".to_string(),
        "application/json, text/javascript, */*; q=0.01".to_string(),
    );
    headers.insert(
        "accept-language".to_string(),
        "ja,en-US;q=0.9,en;q=0.8".to_string(),
    );
    headers.insert("origin".to_string(), FC2_ORIGIN.to_string());
    headers.insert("referer".to_string(), referer.to_string());
    headers.insert("x-requested-with".to_string(), "XMLHttpRequest".to_string());
    headers.insert(
        "content-type".to_string(),
        "application/x-www-form-urlencoded; charset=UTF-8".to_string(),
    );
    if !cookie.trim().is_empty() {
        headers.insert("cookie".to_string(), cookie.trim().to_string());
    }
    headers
}

fn media_headers(channel_id: &str, orz: &str, cookie: &str) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    headers.insert("user-agent".to_string(), FC2_USER_AGENT.to_string());
    headers.insert("origin".to_string(), FC2_ORIGIN.to_string());
    headers.insert("referer".to_string(), format!("{FC2_ORIGIN}/{channel_id}/"));
    let mut ck_parts = Vec::new();
    if !orz.is_empty() {
        ck_parts.push(format!("l_ortkn={orz}"));
    }
    if !cookie.trim().is_empty() {
        ck_parts.push(cookie.trim().to_string());
    }
    if !ck_parts.is_empty() {
        headers.insert("cookie".to_string(), ck_parts.join("; "));
    }
    headers
}

fn is_fc2_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    lower == "live.fc2.com" || lower.ends_with(".live.fc2.com")
}

/// Control grant issued by `getControlServer.php`.
#[derive(Debug, Clone)]
pub struct Fc2ControlGrant {
    pub channel_id: String,
    pub socket_url: String,
    pub control_token: String,
    pub orz_raw: String,
}

impl Fc2ControlGrant {
    pub fn endpoint_url(&self) -> String {
        format!(
            "{}?control_token={}",
            self.socket_url,
            crate::crypto::percent_encode_component(&self.control_token)
        )
    }
}

/// Parses FC2 `allchannellist.php` (public or private-mode directory feed).
pub fn parse_directory_json(body: &str, is_adult_feed: bool) -> PrismResult<Vec<RoomSnapshot>> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "fc2live".to_string(),
        message: format!("allchannellist invalid json: {e}"),
    })?;
    let rows = root
        .get("channel")
        .and_then(Value::as_array)
        .ok_or_else(|| PrismError::Parse {
            platform: "fc2live".to_string(),
            message: "allchannellist missing channel array".to_string(),
        })?;
    let mut seen = HashSet::new();
    let mut rooms = Vec::new();
    for row in rows {
        let Some(row_type) = row.get("type").and_then(json_i64) else {
            continue;
        };
        if row_type != 1 {
            continue;
        }
        let Some(room_id) = row.get("id").and_then(json_str_or_num) else {
            continue;
        };
        if !is_channel_id(&room_id) || !seen.insert(room_id.clone()) {
            continue;
        }
        let creator_name = row
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let title = row
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&creator_name)
            .to_string();
        let cover_url = row
            .get("image")
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("https://"))
            .map(ToString::to_string);
        let cat = row.get("category").and_then(json_i64).unwrap_or(0);
        let area = area_name(cat);
        let pay = row.get("pay").and_then(json_i64).unwrap_or(0);
        let tid = row.get("tid").and_then(json_i64).unwrap_or(0);
        let login = row.get("login").and_then(json_i64).unwrap_or(0);
        let restriction = if pay != 0 || tid != 0 {
            "paid"
        } else if login != 0 {
            "needs_login"
        } else {
            "none"
        };
        let mut metadata = BTreeMap::new();
        metadata.insert("restriction".to_string(), restriction.to_string());
        metadata.insert("is_adult".to_string(), is_adult_feed.to_string());
        if let Some(count) = row.get("count").and_then(json_i64) {
            metadata.insert("viewers".to_string(), count.max(0).to_string());
        }
        rooms.push(RoomSnapshot {
            platform_id: "fc2live".to_string(),
            room_id,
            title: title.clone(),
            creator_name,
            cover_url,
            is_live: true,
            domain: DomainClassifier::classify(area, &[title]),
            aspect: AspectProfile::Auto,
            language: Some("ja".to_string()),
            content_rating: if is_adult_feed {
                ContentRating::Nsfw
            } else {
                ContentRating::General
            },
            tags: if area.is_empty() {
                vec![]
            } else {
                vec![area.to_string()]
            },
            metadata,
        });
    }
    Ok(rooms)
}

/// Parses FC2 `memberApi.php`, returning `(RoomSnapshot, optional_channel_version)`.
pub fn parse_member_json(
    body: &str,
    channel_id: &str,
) -> PrismResult<(RoomSnapshot, Option<String>)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "fc2live".to_string(),
        message: format!("memberApi invalid json: {e}"),
    })?;
    if root.get("status").and_then(json_i64) != Some(1) {
        return Err(PrismError::Parse {
            platform: "fc2live".to_string(),
            message: format!("memberApi: channel `{channel_id}` not found"),
        });
    }
    let data = root.get("data").ok_or_else(|| PrismError::Parse {
        platform: "fc2live".to_string(),
        message: "memberApi: missing data".to_string(),
    })?;
    let ch = data.get("channel_data").ok_or_else(|| PrismError::Parse {
        platform: "fc2live".to_string(),
        message: "memberApi: missing channel_data".to_string(),
    })?;
    let profile = data.get("profile_data");
    if let Some(p) = profile {
        let uid = p.get("userid").and_then(json_str_or_num);
        if uid.is_none() {
            return Err(PrismError::Parse {
                platform: "fc2live".to_string(),
                message: format!("memberApi: channel `{channel_id}` has no owner"),
            });
        }
    }
    let is_live = ch.get("is_publish").and_then(json_i64) == Some(1);
    let is_adult = ch.get("adult").and_then(json_i64) == Some(1);
    let is_limited = ch.get("is_limited").and_then(json_i64).unwrap_or(0) != 0;
    let fee = ch.get("fee").and_then(json_i64).unwrap_or(0) != 0;
    let ticket = ch.get("ticketid").and_then(json_i64).unwrap_or(0) != 0
        || ch.get("ticket_only").and_then(json_i64).unwrap_or(0) != 0;
    let login_only = ch.get("login_only").and_then(json_i64).unwrap_or(0) != 0;
    let restriction = if is_limited {
        "unplayable"
    } else if fee || ticket {
        "paid"
    } else if login_only {
        "needs_login"
    } else {
        "none"
    };
    let cat = ch.get("category").and_then(json_i64).unwrap_or(0);
    let area = area_name(cat);
    let creator_name = profile
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
        .or_else(|| ch.get("tname").and_then(Value::as_str))
        .unwrap_or("")
        .trim()
        .to_string();
    let title = ch
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&creator_name)
        .to_string();
    let cover_url = ch
        .get("image")
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("https://"))
        .map(ToString::to_string);
    let version = ch
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let mut metadata = BTreeMap::new();
    metadata.insert("restriction".to_string(), restriction.to_string());
    metadata.insert("is_adult".to_string(), is_adult.to_string());
    let snap = RoomSnapshot {
        platform_id: "fc2live".to_string(),
        room_id: channel_id.to_string(),
        title: title.clone(),
        creator_name,
        cover_url,
        is_live,
        domain: DomainClassifier::classify(area, &[title]),
        aspect: AspectProfile::Auto,
        language: Some("ja".to_string()),
        content_rating: if is_adult {
            ContentRating::Nsfw
        } else {
            ContentRating::General
        },
        tags: if area.is_empty() {
            vec![]
        } else {
            vec![area.to_string()]
        },
        metadata,
    };
    Ok((snap, version))
}

/// Parses FC2 `getControlServer.php` grant payload.
pub fn parse_control_grant_json(body: &str, channel_id: &str) -> PrismResult<Fc2ControlGrant> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "fc2live".to_string(),
        message: format!("getControlServer invalid json: {e}"),
    })?;
    let status = root.get("status").and_then(json_i64).unwrap_or(-1);
    if status != 0 {
        return Err(PrismError::Parse {
            platform: "fc2live".to_string(),
            message: format!("getControlServer rejected with status {status}"),
        });
    }
    let socket_url = root.get("url").and_then(Value::as_str).unwrap_or("").trim();
    let control_token = root
        .get("control_token")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let orz_raw = root
        .get("orz_raw")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let parsed = Url::parse(socket_url).map_err(|_| PrismError::Parse {
        platform: "fc2live".to_string(),
        message: "getControlServer: invalid socket url".to_string(),
    })?;
    if parsed.scheme() != "wss"
        || !parsed.host_str().is_some_and(is_fc2_host)
        || control_token.is_empty()
        || orz_raw.is_empty()
    {
        return Err(PrismError::Parse {
            platform: "fc2live".to_string(),
            message: "getControlServer: incomplete or untrusted control grant".to_string(),
        });
    }
    Ok(Fc2ControlGrant {
        channel_id: channel_id.to_string(),
        socket_url: socket_url.to_string(),
        control_token: control_token.to_string(),
        orz_raw: orz_raw.to_string(),
    })
}

/// Parses FC2 `get_hls_information` `_response_` message into `(mode -> url)` map.
pub fn parse_hls_playlists_message(
    msg: &Value,
    channel_id: &str,
) -> PrismResult<BTreeMap<i64, String>> {
    let args = msg.get("arguments").ok_or_else(|| PrismError::Parse {
        platform: "fc2live".to_string(),
        message: "get_hls_information missing arguments".to_string(),
    })?;
    let status = args.get("status").and_then(json_i64).unwrap_or(-1);
    if status != 0 {
        return Err(PrismError::Parse {
            platform: "fc2live".to_string(),
            message: format!("get_hls_information status {status}"),
        });
    }
    let mut found = BTreeMap::new();
    for family in [
        "playlists",
        "playlists_high_latency",
        "playlists_middle_latency",
    ] {
        let Some(rows) = args.get(family).and_then(Value::as_array) else {
            continue;
        };
        for row in rows.iter().take(32) {
            if row.get("status").and_then(json_i64) != Some(0) {
                continue;
            }
            let Some(mode) = row.get("mode").and_then(json_i64) else {
                continue;
            };
            let Some(url_str) = row.get("url").and_then(Value::as_str) else {
                continue;
            };
            let Ok(parsed) = Url::parse(url_str) else {
                continue;
            };
            if parsed.scheme() != "https" || !parsed.host_str().is_some_and(is_fc2_host) {
                continue;
            }
            let expected_prefix = format!("/a/stream/{channel_id}/{mode}/");
            if !parsed.path().starts_with(&expected_prefix) {
                continue;
            }
            found.entry(mode).or_insert_with(|| url_str.to_string());
        }
    }
    if found.is_empty() {
        return Err(PrismError::Parse {
            platform: "fc2live".to_string(),
            message: "get_hls_information returned no usable playlists".to_string(),
        });
    }
    Ok(found)
}

type Fc2Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

/// Long-lived FC2 control WebSocket handle keeping the 15s WebSocket ping alive so
/// FC2 media playlists remain authorized during playback and recording.
pub struct Fc2ControlHandle {
    pub channel_id: String,
    pub playlists: BTreeMap<i64, String>,
    pub orz_raw: String,
    alive: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<String>>>,
    stop_tx: Option<oneshot::Sender<()>>,
}

impl Fc2ControlHandle {
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().clone()
    }

    pub fn play_resolution(&self, quality_id: Option<&str>, cookie: &str) -> PlayResolution {
        build_fc2_play_resolution(
            &self.channel_id,
            &self.orz_raw,
            &self.playlists,
            quality_id,
            cookie,
        )
    }

    pub fn stop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for Fc2ControlHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn build_fc2_play_resolution(
    channel_id: &str,
    orz_raw: &str,
    playlists: &BTreeMap<i64, String>,
    quality_id: Option<&str>,
    cookie: &str,
) -> PlayResolution {
    let mut qualities = Vec::new();
    for (mode, label, sort) in TIER_QUALITIES {
        if [0, 1, 2]
            .iter()
            .any(|off| playlists.contains_key(&(mode + off)))
        {
            qualities.push(PlayQuality {
                id: mode.to_string(),
                label: label.to_string(),
                sort_order: sort,
                codec: None,
            });
        }
    }
    if [0, 1, 2].iter().any(|m| playlists.contains_key(m)) {
        qualities.push(PlayQuality {
            id: "auto".to_string(),
            label: "自适应 HLS".to_string(),
            sort_order: 1,
            codec: None,
        });
    }

    let wanted = quality_id
        .filter(|q| qualities.iter().any(|x| x.id == *q))
        .map(ToString::to_string)
        .or_else(|| qualities.first().map(|q| q.id.clone()))
        .unwrap_or_else(|| "auto".to_string());
    let chosen_url = if wanted == "auto" {
        [0i64, 1, 2].iter().find_map(|m| playlists.get(m))
    } else {
        wanted.parse::<i64>().ok().and_then(|m| {
            [1i64, 0, 2]
                .iter()
                .find_map(|off| playlists.get(&(m + off)))
        })
    }
    .or_else(|| playlists.values().next())
    .cloned()
    .unwrap_or_default();

    let headers = media_headers(channel_id, orz_raw, cookie);
    let lines = if chosen_url.is_empty() {
        vec![]
    } else {
        vec![PlayLine {
            line_id: format!("fc2|{wanted}"),
            url: chosen_url,
            format: StreamFormat::Hls,
            codec: None,
            headers,
            expires_at_ms: None,
        }]
    };
    PlayResolution {
        platform_id: "fc2live".to_string(),
        room_id: channel_id.to_string(),
        applied_quality_id: wanted,
        qualities,
        lines,
    }
}

async fn open_control_connection(
    grant: &Fc2ControlGrant,
) -> PrismResult<(
    BTreeMap<i64, String>,
    futures_util::stream::SplitSink<Fc2Ws, Message>,
    futures_util::stream::SplitStream<Fc2Ws>,
)> {
    let ws_url = grant.endpoint_url();
    validate_outbound_url_with_policy(&ws_url, OutboundPolicy::StrictSsrf)?;
    let mut req = ws_url
        .into_client_request()
        .map_err(|e| PrismError::Network(format!("fc2 ws request error: {e}")))?;
    for (k, v) in [
        ("origin", FC2_ORIGIN.to_string()),
        ("user-agent", FC2_USER_AGENT.to_string()),
        ("cookie", format!("l_ortkn={}", grant.orz_raw)),
    ] {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(&v),
        ) {
            req.headers_mut().insert(name, val);
        }
    }
    let (ws_stream, _) = tokio::time::timeout(
        Duration::from_secs(12),
        connect_async_with_config(req, None, false),
    )
    .await
    .map_err(|_| PrismError::Network("fc2 control ws connect timeout".to_string()))?
    .map_err(|e| PrismError::Network(format!("fc2 control ws failed: {e}")))?;
    let (mut sink, mut stream) = ws_stream.split();

    let playlists_res = tokio::time::timeout(Duration::from_secs(12), async {
        let mut requested = false;
        while let Some(msg_res) = stream.next().await {
            let msg =
                msg_res.map_err(|e| PrismError::Network(format!("fc2 control read error: {e}")))?;
            let Message::Text(text) = msg else {
                continue;
            };
            let Ok(val) = serde_json::from_str::<Value>(text.as_str()) else {
                continue;
            };
            match val.get("name").and_then(Value::as_str) {
                Some("connect_complete") if !requested => {
                    requested = true;
                    sink.send(Message::Text(
                        r#"{"name":"get_hls_information","arguments":{},"id":1}"#.into(),
                    ))
                    .await
                    .map_err(|e| PrismError::Network(format!("fc2 control send error: {e}")))?;
                }
                Some("_response_") if val.get("id").and_then(json_i64) == Some(1) => {
                    return parse_hls_playlists_message(&val, &grant.channel_id);
                }
                Some("control_disconnection") => {
                    return Err(PrismError::Network(
                        "fc2 control disconnected before HLS answer".to_string(),
                    ));
                }
                _ => {}
            }
        }
        Err(PrismError::Network(
            "fc2 control closed before HLS answer".to_string(),
        ))
    })
    .await
    .map_err(|_| PrismError::Network("fc2 get_hls_information timeout".to_string()));

    match playlists_res {
        Ok(Ok(playlists)) => Ok((playlists, sink, stream)),
        Ok(Err(e)) => {
            let _ = sink.close().await;
            Err(e)
        }
        Err(e) => {
            let _ = sink.close().await;
            Err(e)
        }
    }
}

/// Async live adapter for FC2 Live (public + private-mode directories, cookie auth, control WS).
pub struct Fc2LiveAdapter {
    client: Arc<StealthTlsClient>,
    origin_base: String,
}

impl Fc2LiveAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self::with_base_url(client, FC2_ORIGIN)
    }

    pub fn with_base_url(client: Arc<StealthTlsClient>, origin_base: impl Into<String>) -> Self {
        Self {
            client,
            origin_base: origin_base.into().trim_end_matches('/').to_string(),
        }
    }

    async fn fetch_member_raw(
        &self,
        channel_id: &str,
        cookie: &str,
    ) -> PrismResult<(RoomSnapshot, Option<String>)> {
        let id = Fc2LiveSite.parse_room_id(channel_id)?;
        let url = format!("{}/api/memberApi.php", self.origin_base);
        let form = format!("channel=1&profile=1&user=1&streamid={id}");
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &url,
                &api_headers(cookie, &format!("{}/", self.origin_base)),
                Some(Bytes::from(form)),
                "fc2live",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "fc2live".to_string(),
            message: format!("memberApi invalid UTF-8: {e}"),
        })?;
        parse_member_json(&text, &id)
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        Ok(self
            .fetch_member_raw(room_id, cookie.unwrap_or(""))
            .await?
            .0)
    }

    pub async fn fetch_control_grant(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<Fc2ControlGrant> {
        let ck = cookie.unwrap_or("");
        let (snap, version) = self.fetch_member_raw(room_id, ck).await?;
        if !snap.is_live {
            return Err(PrismError::Parse {
                platform: "fc2live".to_string(),
                message: format!("channel `{}` is offline", snap.room_id),
            });
        }
        let ver = version.ok_or_else(|| PrismError::Parse {
            platform: "fc2live".to_string(),
            message: format!("channel `{}` live without version", snap.room_id),
        })?;
        let url = format!("{}/api/getControlServer.php", self.origin_base);
        let form = format!(
            "channel_id={}&mode=play&orz=&channel_version={}&client_version=2.1.0%0A+%5B1%5D&client_type=pc&client_app=browser_hls&ipv6=",
            crate::crypto::percent_encode_component(&snap.room_id),
            crate::crypto::percent_encode_component(&ver),
        );
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &url,
                &api_headers(ck, &format!("{}/{}/", self.origin_base, snap.room_id)),
                Some(Bytes::from(form)),
                "fc2live",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "fc2live".to_string(),
            message: format!("getControlServer invalid UTF-8: {e}"),
        })?;
        parse_control_grant_json(&text, &snap.room_id)
    }

    /// Opens a long-lived FC2 control WebSocket keeping the 15s WebSocket ping alive
    /// until the returned [`Fc2ControlHandle`] is stopped or dropped.
    pub async fn open_control_handle(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<Fc2ControlHandle> {
        let ck = cookie.unwrap_or("");
        let grant = self.fetch_control_grant(room_id, Some(ck)).await?;
        let (playlists, mut sink, mut stream) = open_control_connection(&grant).await?;
        let alive = Arc::new(AtomicBool::new(true));
        let last_error = Arc::new(Mutex::new(None));
        let (stop_tx, mut stop_rx) = oneshot::channel();

        let worker_alive = Arc::clone(&alive);
        let worker_err = Arc::clone(&last_error);
        tokio::spawn(async move {
            let mut ping_iv = tokio::time::interval(Duration::from_secs(15));
            ping_iv.tick().await;
            loop {
                tokio::select! {
                    _ = &mut stop_rx => {
                        let _ = sink.close().await;
                        break;
                    }
                    _ = ping_iv.tick() => {
                        if let Err(e) = sink.send(Message::Ping(Bytes::new())).await {
                            *worker_err.lock() = Some(format!("fc2 control ping failed: {e}"));
                            break;
                        }
                    }
                    msg_opt = stream.next() => {
                        let Some(msg_res) = msg_opt else {
                            *worker_err.lock() = Some("fc2 control closed by server".to_string());
                            break;
                        };
                        let Ok(msg) = msg_res else {
                            *worker_err.lock() = Some("fc2 control read error".to_string());
                            break;
                        };
                        match msg {
                            Message::Text(text) => {
                                if let Ok(val) = serde_json::from_str::<Value>(text.as_str()) {
                                    if val.get("name").and_then(Value::as_str) == Some("control_disconnection") {
                                        let code = val
                                            .get("arguments")
                                            .and_then(|a| a.get("code"))
                                            .and_then(json_i64);
                                        *worker_err.lock() = Some(format!("fc2 control_disconnection ({code:?})"));
                                        break;
                                    }
                                }
                            }
                            Message::Ping(p) => {
                                let _ = sink.send(Message::Pong(p)).await;
                            }
                            Message::Close(_) => {
                                *worker_err.lock() = Some("fc2 control closed by peer".to_string());
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
            worker_alive.store(false, Ordering::Relaxed);
        });

        Ok(Fc2ControlHandle {
            channel_id: grant.channel_id,
            playlists,
            orz_raw: grant.orz_raw,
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
        let grant = self.fetch_control_grant(room_id, Some(ck)).await?;
        let (playlists, mut sink, _stream) = open_control_connection(&grant).await?;
        let _ = sink.close().await;
        Ok(build_fc2_play_resolution(
            &grant.channel_id,
            &grant.orz_raw,
            &playlists,
            quality_id,
            ck,
        ))
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let grant = self.fetch_control_grant(room_id, cookie).await?;
        let mut headers = BTreeMap::new();
        headers.insert("origin".to_string(), FC2_ORIGIN.to_string());
        headers.insert("user-agent".to_string(), FC2_USER_AGENT.to_string());
        headers.insert("cookie".to_string(), format!("l_ortkn={}", grant.orz_raw));
        Ok(DanmakuEndpoint {
            platform_id: "fc2live".to_string(),
            room_id: grant.channel_id.clone(),
            urls: vec![grant.endpoint_url()],
            token: grant.orz_raw,
            uid: 0,
            buvid: String::new(),
            headers,
        })
    }

    pub async fn fetch_popular(&self, include_nsfw: bool) -> PrismResult<LiveRoomPage> {
        let mut all = Vec::new();
        let pub_url = format!("{}/contents/allchannellist.php", self.origin_base);
        let pub_resp = self
            .client
            .send_request_full(
                Method::POST,
                &pub_url,
                &api_headers("", &format!("{}/", self.origin_base)),
                None,
                "fc2live",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let pub_text =
            String::from_utf8(pub_resp.body.to_vec()).map_err(|e| PrismError::Parse {
                platform: "fc2live".to_string(),
                message: format!("allchannellist invalid UTF-8: {e}"),
            })?;
        all.extend(parse_directory_json(&pub_text, false)?);

        if include_nsfw {
            let adult_url = format!("{}/adult/contents/allchannellist.php", self.origin_base);
            if let Ok(ad_resp) = self
                .client
                .send_request_full(
                    Method::POST,
                    &adult_url,
                    &api_headers("", &format!("{}/adult/", self.origin_base)),
                    None,
                    "fc2live",
                    NetworkMode::ProxyRecommended,
                )
                .await
            {
                if let Ok(ad_text) = String::from_utf8(ad_resp.body.to_vec()) {
                    if let Ok(ad_rooms) = parse_directory_json(&ad_text, true) {
                        all.extend(ad_rooms);
                    }
                }
            }
        }
        Ok(LiveRoomPage {
            has_more: false,
            rooms: all,
        })
    }

    pub async fn search_rooms(
        &self,
        keyword: &str,
        include_nsfw: bool,
    ) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            return Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            });
        }
        if let Ok(id) = Fc2LiveSite.parse_room_id(trimmed) {
            if let Ok(snap) = self.fetch_room_detail(&id, None).await {
                return Ok(LiveRoomPage {
                    rooms: vec![snap],
                    has_more: false,
                });
            }
        }
        let q = trimmed.to_ascii_lowercase();
        let all = self.fetch_popular(include_nsfw).await?;
        let rooms = all
            .rooms
            .into_iter()
            .filter(|r| {
                r.room_id.contains(&q)
                    || r.creator_name.to_ascii_lowercase().contains(&q)
                    || r.title.to_ascii_lowercase().contains(&q)
                    || r.tags.iter().any(|t| t.to_ascii_lowercase().contains(&q))
            })
            .collect();
        Ok(LiveRoomPage {
            rooms,
            has_more: false,
        })
    }
}

pub struct Fc2LiveSite;

impl LiveSite for Fc2LiveSite {
    fn platform_id(&self) -> &'static str {
        "fc2live"
    }

    fn display_name(&self) -> &'static str {
        "FC2 Live"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        if !parsed.host_str()?.eq_ignore_ascii_case("live.fc2.com") {
            return None;
        }
        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            [id] if is_channel_id(id) => Some((*id).to_string()),
            [loc, id]
                if LOCALES.contains(&loc.to_ascii_lowercase().as_str()) && is_channel_id(id) =>
            {
                Some((*id).to_string())
            }
            _ => None,
        }
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim();
        if is_channel_id(trimmed) {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "fc2live".to_string(),
            message: format!("invalid fc2 channel id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_public_and_adult_directories_with_restrictions() {
        let json = r#"{
            "time": 1700000000,
            "channel": [
                {"id": "12345678", "type": 1, "name": "ChA", "title": "Talk", "category": 1, "pay": 0, "tid": 0, "login": 0, "count": 42},
                {"id": "87654321", "type": 1, "name": "ChB", "title": "Paid", "category": 4, "pay": 1, "tid": 0, "login": 2, "count": 9},
                {"id": "99999999", "type": 2, "name": "TwoShot", "title": "Skip", "category": 1, "pay": 0, "tid": 0, "login": 0}
            ]
        }"#;
        let pub_rooms = parse_directory_json(json, false).unwrap();
        assert_eq!(pub_rooms.len(), 2);
        assert_eq!(pub_rooms[0].content_rating, ContentRating::General);
        assert_eq!(
            pub_rooms[1].metadata.get("restriction").map(String::as_str),
            Some("paid")
        );

        let adult_rooms = parse_directory_json(json, true).unwrap();
        assert_eq!(adult_rooms[0].content_rating, ContentRating::Nsfw);
        assert_eq!(
            adult_rooms[0].metadata.get("is_adult").map(String::as_str),
            Some("true")
        );
    }

    #[test]
    fn parses_fc2_member_grant_and_hls_playlists() {
        let member = r#"{
            "status": 1,
            "data": {
                "channel_data": {"channelid": "12345678", "is_publish": 1, "adult": 1, "is_limited": 0, "fee": 0, "ticketid": 0, "ticket_only": 0, "login_only": 0, "category": 1, "title": "Late Show", "version": "abc123"},
                "profile_data": {"userid": "u1", "name": "Host"}
            }
        }"#;
        let (snap, ver) = parse_member_json(member, "12345678").unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.content_rating, ContentRating::Nsfw);
        assert_eq!(ver.as_deref(), Some("abc123"));

        let grant_json = r#"{"status":0,"url":"wss://control-n1.live.fc2.com/control/channels/12345678","control_token":"jwt.tok","orz_raw":"orz_123"}"#;
        let g = parse_control_grant_json(grant_json, "12345678").unwrap();
        assert_eq!(g.orz_raw, "orz_123");

        let hls = serde_json::json!({
            "name": "_response_",
            "id": 1,
            "arguments": {
                "status": 0,
                "playlists_high_latency": [
                    {"mode": 31, "status": 0, "url": "https://cdn.live.fc2.com/a/stream/12345678/31/playlist?c=x&d=y"}
                ],
                "playlists": [
                    {"mode": 0, "status": 0, "url": "https://cdn.live.fc2.com/a/stream/12345678/0/master_playlist?c=x&d=y&targets=30"}
                ]
            }
        });
        let map = parse_hls_playlists_message(&hls, "12345678").unwrap();
        assert!(map.contains_key(&31));
        assert!(map.contains_key(&0));
    }
}
