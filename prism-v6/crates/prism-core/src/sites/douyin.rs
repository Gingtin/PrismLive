use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::Value;

use crate::crypto::{md5_hex, percent_encode_component};
use crate::{DomainClassifier, LiveSite};

const X_BOGUS_ALPHABET: &[u8; 64] =
    b"Dkdpgh4ZKsQB80/Mfvw36XI1R25+WUAlEi7NLboqYTOPuzmFjJnryx9HVGcaStCe";
pub const DOUYIN_DANMAKU_HOSTS: [&str; 2] = [
    "webcast100-ws-web-lq.douyin.com",
    "webcast100-ws-web-hl.douyin.com",
];

pub const DOUYIN_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

/// Extracts `ttwid=...` (and `UIFID_TEMP=...` if present) from `Set-Cookie` headers.
pub fn extract_ttwid_from_cookies(set_cookies: &[String]) -> Option<String> {
    let mut parts = Vec::new();
    for raw in set_cookies {
        let kv = raw.split(';').next().unwrap_or("").trim();
        if kv.starts_with("ttwid=") || kv.starts_with("UIFID_TEMP=") {
            parts.push(kv.to_string());
        }
    }
    if parts.iter().any(|p| p.starts_with("ttwid=")) {
        Some(parts.join("; "))
    } else {
        None
    }
}

fn api_headers(cookie: &str) -> HashMap<String, String> {
    let mut headers = HashMap::new();
    headers.insert("user-agent".to_string(), DOUYIN_USER_AGENT.to_string());
    headers.insert("origin".to_string(), "https://live.douyin.com".to_string());
    headers.insert(
        "referer".to_string(),
        "https://live.douyin.com/".to_string(),
    );
    if !cookie.trim().is_empty() {
        headers.insert("cookie".to_string(), cookie.trim().to_string());
    }
    headers
}

fn media_headers(room_id: &str, cookie: &str) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    headers.insert("user-agent".to_string(), DOUYIN_USER_AGENT.to_string());
    headers.insert("origin".to_string(), "https://live.douyin.com".to_string());
    headers.insert(
        "referer".to_string(),
        format!("https://live.douyin.com/{room_id}"),
    );
    if !cookie.trim().is_empty() {
        headers.insert("cookie".to_string(), cookie.trim().to_string());
    }
    headers
}

fn quality_rank(key: &str) -> (i32, &'static str) {
    match key {
        "ORIGIN" | "ORIGION" => (100, "原画"),
        "FULL_HD1" | "UHD" => (90, "蓝光"),
        "HD1" | "HD" => (80, "超清"),
        "SD1" => (70, "高清"),
        "SD2" | "SD" => (60, "标清"),
        "LD" => (50, "流畅"),
        "MD" => (45, "标清"),
        _ => (40, "默认"),
    }
}

fn normalize_douyin_codec(val: Option<&Value>) -> Option<String> {
    let raw = val?.as_str()?.trim().to_ascii_lowercase();
    let compact: String = raw.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    match compact.as_str() {
        "h264" | "264" | "avc" | "avc1" => Some("avc".to_string()),
        "h265" | "265" | "hevc" | "hev1" | "hvc1" | "bytevc1" => Some("hevc".to_string()),
        _ => None,
    }
}

fn rc4_bytes(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut s: [u8; 256] = core::array::from_fn(|i| i as u8);
    let mut j = 0usize;
    for i in 0..256 {
        j = (j + usize::from(s[i]) + usize::from(key[i % key.len()])) & 0xFF;
        s.swap(i, j);
    }
    let mut i = 0usize;
    j = 0;
    let mut out = Vec::with_capacity(data.len());
    for &b in data {
        i = (i + 1) & 0xFF;
        j = (j + usize::from(s[i])) & 0xFF;
        s.swap(i, j);
        let k = s[(usize::from(s[i]) + usize::from(s[j])) & 0xFF];
        out.push(b ^ k);
    }
    out
}

fn md5_digest_raw(input: &[u8]) -> [u8; 16] {
    let hex_str = md5_hex(input);
    let mut out = [0u8; 16];
    for (idx, slot) in out.iter_mut().enumerate() {
        let start = idx * 2;
        if let Some(pair) = hex_str.get(start..start + 2) {
            *slot = u8::from_str_radix(pair, 16).unwrap_or(0);
        }
    }
    out
}

/// Computes Douyin's 16-char X-Bogus danmaku signature matching v5 `DouyinSigner.xBogus`.
pub fn generate_x_bogus(ms_stub_hex: &str, random1: u8, random2: u8) -> PrismResult<String> {
    if ms_stub_hex.len() != 32 || !ms_stub_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(PrismError::InvalidArgument(
            "ms_stub_hex must be 32 hex digits".to_string(),
        ));
    }
    let mut raw_stub = [0u8; 16];
    for (idx, slot) in raw_stub.iter_mut().enumerate() {
        let start = idx * 2;
        *slot = u8::from_str_radix(&ms_stub_hex[start..start + 2], 16).unwrap_or(0);
    }
    let digest = md5_digest_raw(&raw_stub);
    let mut payload = [
        1u8, 0, 1, 0x0e, 0x45, 0x3f, digest[14], digest[15], random2, 0,
    ];
    let mut check = 0u8;
    for &b in &payload[..9] {
        check ^= b;
    }
    payload[9] = check;
    let encrypted = rc4_bytes(&[random2], &payload);
    let mut bytes = Vec::with_capacity(12);
    bytes.push(0x40 | (random1 & 0x1F));
    bytes.push(random2);
    bytes.extend_from_slice(&encrypted);
    let mut out = String::with_capacity(16);
    for idx in (0..bytes.len()).step_by(3) {
        let n = (u32::from(bytes[idx]) << 16)
            | (u32::from(bytes.get(idx + 1).copied().unwrap_or(0)) << 8)
            | u32::from(bytes.get(idx + 2).copied().unwrap_or(0));
        for shift in [18u32, 12, 6, 0] {
            let i = ((n >> shift) & 0x3F) as usize;
            out.push(X_BOGUS_ALPHABET[i] as char);
        }
    }
    Ok(out)
}

/// Computes Douyin's WebSocket IM `signature` query parameter for `(room_id, user_unique_id)`.
pub fn generate_danmaku_signature(room_id: &str, user_unique_id: &str) -> String {
    let stub = format!(
        "live_id=1,aid=6383,version_code=180800,webcast_sdk_version=1.0.15,room_id={room_id},sub_room_id=,sub_channel_id=,did_rule=3,user_unique_id={user_unique_id},device_platform=web,device_type=,ac=,identity=audience"
    );
    let ms_stub = md5_hex(stub.as_bytes());
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(1);
    let r1 = (nanos & 0xFF) as u8;
    let r2 = (((nanos >> 8) & 0xFE) as u8).max(1);
    generate_x_bogus(&ms_stub, r1, r2).unwrap_or_default()
}

fn generate_visitor_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(1);
    let second_digit = 3 + ((nanos % 7) as u8);
    let tail = format!("{:017}", nanos % 100_000_000_000_000_000u128);
    format!("7{second_digit}{tail}")
}

fn parse_json_or_obj(value: &Value) -> Option<Value> {
    if value.is_object() {
        return Some(value.clone());
    }
    let s = value.as_str()?.trim();
    if s.starts_with('{') {
        serde_json::from_str(s).ok()
    } else {
        None
    }
}

fn find_key_in_value<'a>(
    node: &'a Value,
    key: &str,
    predicate: &dyn Fn(&Value) -> bool,
) -> Option<&'a Value> {
    match node {
        Value::Object(map) => {
            if map.contains_key(key) && predicate(node) {
                return Some(node);
            }
            for v in map.values() {
                if let Some(found) = find_key_in_value(v, key, predicate) {
                    return Some(found);
                }
            }
        }
        Value::Array(arr) => {
            for v in arr {
                if let Some(found) = find_key_in_value(v, key, predicate) {
                    return Some(found);
                }
            }
        }
        _ => {}
    }
    None
}

fn resolve_rsc_refs(node: &Value, rows: &HashMap<String, (bool, String)>, hops: u8) -> Value {
    match node {
        Value::String(s) => {
            if !s.starts_with('$') {
                return node.clone();
            }
            if let Some(rest) = s.strip_prefix("$$") {
                return Value::String(format!("${rest}"));
            }
            if s == "$undefined" {
                return Value::Null;
            }
            let ref_id = &s[1..];
            if hops >= 8 || ref_id.is_empty() || !ref_id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return node.clone();
            }
            let Some((is_text, val)) = rows.get(ref_id) else {
                return node.clone();
            };
            if *is_text {
                return Value::String(val.clone());
            }
            serde_json::from_str::<Value>(val)
                .map(|parsed| resolve_rsc_refs(&parsed, rows, hops.saturating_add(1)))
                .unwrap_or_else(|_| node.clone())
        }
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|v| resolve_rsc_refs(v, rows, hops))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), resolve_rsc_refs(v, rows, hops));
            }
            Value::Object(out)
        }
        _ => node.clone(),
    }
}

/// Extracts `roomStore.roomInfo.room` JSON from Douyin's `self.__pace_f.push` RSC HTML payload.
pub fn extract_room_json_from_html(html: &str) -> PrismResult<String> {
    let mut flight = String::new();
    let marker = "self.__pace_f.push([1,\"";
    let mut search_from = 0usize;
    while let Some(rel) = html[search_from..].find(marker) {
        let quote_start = search_from + rel + marker.len() - 1;
        let bytes = html.as_bytes();
        let mut idx = quote_start + 1;
        while idx < bytes.len() {
            match bytes[idx] {
                b'\\' => idx = idx.saturating_add(2),
                b'"' => break,
                _ => idx += 1,
            }
        }
        if idx >= bytes.len() {
            break;
        }
        if let Ok(chunk) = serde_json::from_str::<String>(&html[quote_start..=idx]) {
            flight.push_str(&chunk);
        }
        search_from = idx + 1;
    }
    if flight.is_empty() {
        return Err(PrismError::Parse {
            platform: "douyin".to_string(),
            message: "room page: no __pace_f RSC payload found".to_string(),
        });
    }

    let raw = flight.as_bytes();
    let mut rows: HashMap<String, (bool, String)> = HashMap::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        let Some(colon_rel) = raw[pos..].iter().position(|&b| b == b':') else {
            break;
        };
        let colon = pos + colon_rel;
        let id = String::from_utf8_lossy(&raw[pos..colon]).trim().to_string();
        if colon + 1 < raw.len() && raw[colon + 1] == b'T' {
            let Some(comma_rel) = raw[colon + 2..].iter().position(|&b| b == b',') else {
                break;
            };
            let comma = colon + 2 + comma_rel;
            let hex_len = String::from_utf8_lossy(&raw[colon + 2..comma]);
            let Ok(size) = usize::from_str_radix(hex_len.trim(), 16) else {
                break;
            };
            let start = comma + 1;
            let end = start.saturating_add(size).min(raw.len());
            rows.insert(
                id,
                (true, String::from_utf8_lossy(&raw[start..end]).into_owned()),
            );
            pos = end;
        } else {
            let end = raw[colon + 1..]
                .iter()
                .position(|&b| b == b'\n')
                .map(|r| colon + 1 + r)
                .unwrap_or(raw.len());
            rows.insert(
                id,
                (
                    false,
                    String::from_utf8_lossy(&raw[colon + 1..end]).into_owned(),
                ),
            );
            pos = end.saturating_add(1);
        }
    }

    for (is_text, val) in rows.values() {
        if *is_text || !val.contains("\"roomStore\"") {
            continue;
        }
        if !val.starts_with('[') && !val.starts_with('{') {
            continue;
        }
        let Ok(decoded) = serde_json::from_str::<Value>(val) else {
            continue;
        };
        let found = find_key_in_value(&decoded, "roomStore", &|state| {
            state
                .get("roomStore")
                .and_then(|rs| rs.get("roomInfo"))
                .and_then(|ri| ri.get("room"))
                .is_some_and(Value::is_object)
        });
        if let Some(holder) = found {
            let resolved = resolve_rsc_refs(holder, &rows, 0);
            if let Some(room) = resolved
                .get("roomStore")
                .and_then(|rs| rs.get("roomInfo"))
                .and_then(|ri| ri.get("room"))
                .filter(|r| r.is_object())
            {
                return serde_json::to_string(room).map_err(|e| PrismError::Parse {
                    platform: "douyin".to_string(),
                    message: format!("room page: failed to serialize room: {e}"),
                });
            }
        }
    }

    Err(PrismError::Parse {
        platform: "douyin".to_string(),
        message: "room page: roomStore.roomInfo.room missing".to_string(),
    })
}

fn first_stream_url_object(root: &Value) -> Option<&Value> {
    let room = root
        .get("data")
        .and_then(|d| d.get("data"))
        .and_then(|arr| arr.get(0))
        .unwrap_or(root);
    room.get("stream_url")
}

/// Parses Douyin `webcast/room/web/enter/` JSON or extracted room JSON into a [`PlayResolution`].
pub fn parse_enter_room_play_resolution(
    body: &str,
    room_id: &str,
    cookie: &str,
) -> PrismResult<PlayResolution> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "douyin".to_string(),
        message: format!("enter room: invalid json: {e}"),
    })?;
    let stream_url = first_stream_url_object(&root).ok_or_else(|| PrismError::Parse {
        platform: "douyin".to_string(),
        message: "enter room: missing stream_url (room may be offline)".to_string(),
    })?;

    let mut qualities_map: BTreeMap<String, PlayQuality> = BTreeMap::new();
    let mut lines_by_q: BTreeMap<String, Vec<PlayLine>> = BTreeMap::new();
    let m_headers = media_headers(room_id, cookie);

    let mut push_line =
        |qkey: &str, url: &str, format: StreamFormat, suffix: &str, codec: Option<String>| {
            let trimmed = url.trim();
            if trimmed.is_empty()
                || qkey.eq_ignore_ascii_case("ao")
                || trimmed.contains("only_audio=1")
            {
                return;
            }
            let upper = qkey.to_ascii_uppercase();
            let (sort_order, label) = quality_rank(&upper);
            let q_entry = qualities_map
                .entry(upper.clone())
                .or_insert_with(|| PlayQuality {
                    id: upper.clone(),
                    label: label.to_string(),
                    sort_order,
                    codec: codec.clone(),
                });
            if q_entry.codec.is_none() && codec.is_some() {
                q_entry.codec = codec.clone();
            }
            let lines = lines_by_q.entry(upper.clone()).or_default();
            if lines.iter().any(|l| l.url == trimmed) {
                return;
            }
            lines.push(PlayLine {
                line_id: format!("{upper}|{suffix}"),
                url: trimmed.to_string(),
                format,
                codec,
                headers: m_headers.clone(),
                expires_at_ms: None,
            });
        };

    if let Some(raw_sd) = stream_url
        .get("live_core_sdk_data")
        .and_then(|l| l.get("pull_data"))
        .and_then(|p| p.get("stream_data"))
        .and_then(parse_json_or_obj)
    {
        if let Some(data_map) = raw_sd.get("data").and_then(Value::as_object) {
            for (qkey, entry) in data_map {
                let Some(main) = entry.get("main") else {
                    continue;
                };
                let sdk_params = main.get("sdk_params").and_then(parse_json_or_obj);
                let codec = normalize_douyin_codec(
                    sdk_params
                        .as_ref()
                        .and_then(|sp| sp.get("VCodec").or_else(|| sp.get("v_codec"))),
                );
                if let Some(flv) = main.get("flv").and_then(Value::as_str) {
                    push_line(qkey, flv, StreamFormat::Flv, "flv", codec.clone());
                }
                if let Some(hls) = main.get("hls").and_then(Value::as_str) {
                    push_line(qkey, hls, StreamFormat::Hls, "hls", codec);
                }
            }
        }
    }

    for (field, format, suffix) in [
        ("flv_pull_url", StreamFormat::Flv, "flv"),
        ("hls_pull_url_map", StreamFormat::Hls, "hls"),
    ] {
        let Some(obj) = stream_url.get(field).and_then(Value::as_object) else {
            continue;
        };
        for (qkey, raw_url) in obj {
            if let Some(url) = raw_url.as_str() {
                push_line(qkey, url, format, suffix, None);
            }
        }
    }

    let mut qualities: Vec<PlayQuality> = qualities_map.into_values().collect();
    qualities.sort_by_key(|a| std::cmp::Reverse(a.sort_order));
    let applied_id = qualities.first().map(|q| q.id.clone()).unwrap_or_default();
    let lines = lines_by_q.remove(&applied_id).unwrap_or_default();

    Ok(PlayResolution {
        platform_id: "douyin".to_string(),
        room_id: room_id.to_string(),
        applied_quality_id: applied_id,
        qualities,
        lines,
    })
}

/// Parses unsigned `live.douyin.com/webcast/feed/` recommendations into a [`LiveRoomPage`].
pub fn parse_feed_json(body: &str) -> PrismResult<LiveRoomPage> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "douyin".to_string(),
        message: format!("feed: invalid json: {e}"),
    })?;
    let raw_list = root
        .get("data")
        .and_then(|d| {
            d.as_array()
                .or_else(|| d.get("data").and_then(Value::as_array))
        })
        .ok_or_else(|| PrismError::Parse {
            platform: "douyin".to_string(),
            message: "feed: missing room list".to_string(),
        })?;
    let mut rooms = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for env in raw_list {
        let parsed_inner = env.get("data").and_then(parse_json_or_obj);
        let parsed_room = env.get("room").and_then(parse_json_or_obj);
        let room_val = parsed_inner
            .as_ref()
            .filter(|v| v.get("owner").is_some() || v.get("title").is_some())
            .or_else(|| {
                parsed_room
                    .as_ref()
                    .filter(|v| v.get("owner").is_some() || v.get("title").is_some())
            })
            .unwrap_or(env);
        let owner = room_val.get("owner").or_else(|| env.get("owner"));
        let room_id = [
            env.get("web_rid"),
            owner.and_then(|o| o.get("web_rid")),
            room_val.get("web_rid"),
            room_val.get("id_str"),
        ]
        .into_iter()
        .flatten()
        .find_map(|v| {
            v.as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "0")
                .map(ToString::to_string)
                .or_else(|| v.as_u64().filter(|&n| n > 0).map(|n| n.to_string()))
        });
        let Some(room_id) = room_id else {
            continue;
        };
        if !seen.insert(room_id.clone()) {
            continue;
        }
        let title = room_val
            .get("title")
            .or_else(|| env.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let creator_name = owner
            .and_then(|o| o.get("nickname"))
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();
        let cover_url = room_val
            .get("cover")
            .and_then(|c| c.get("url_list"))
            .and_then(|a| a.get(0))
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let area = room_val
            .get("tag_name")
            .or_else(|| env.get("tag_name"))
            .and_then(Value::as_str)
            .unwrap_or("热门推荐");
        rooms.push(RoomSnapshot {
            platform_id: "douyin".to_string(),
            room_id,
            title: title.clone(),
            creator_name,
            cover_url,
            is_live: true,
            domain: DomainClassifier::classify(area, &[title]),
            aspect: AspectProfile::Auto,
            language: Some("zh".to_string()),
            content_rating: ContentRating::General,
            tags: vec![area.to_string()],
            metadata: BTreeMap::new(),
        });
    }
    let has_more = !rooms.is_empty();
    Ok(LiveRoomPage { rooms, has_more })
}

/// Async live adapter for Douyin with anonymous `ttwid` cookie bootstrap.
pub struct DouyinAdapter {
    client: Arc<StealthTlsClient>,
    live_base: String,
    anon_cookie: Mutex<Option<String>>,
}

impl DouyinAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self::with_base_url(client, "https://live.douyin.com")
    }

    pub fn with_base_url(client: Arc<StealthTlsClient>, live_base: impl Into<String>) -> Self {
        Self {
            client,
            live_base: live_base.into().trim_end_matches('/').to_string(),
            anon_cookie: Mutex::new(None),
        }
    }

    async fn ensure_cookie(&self, login_cookie: Option<&str>) -> String {
        let user = login_cookie.unwrap_or("").trim();
        if !user.is_empty() {
            return user.to_string();
        }
        if let Some(cached) = self.anon_cookie.lock().clone() {
            return cached;
        }
        let boot_url = format!("{}/?from_nav=1", self.live_base);
        if let Ok(resp) = self
            .client
            .send_request_full(
                Method::GET,
                &boot_url,
                &api_headers(""),
                None,
                "douyin",
                NetworkMode::Direct,
            )
            .await
        {
            if let Some(ck) = extract_ttwid_from_cookies(&resp.set_cookies) {
                *self.anon_cookie.lock() = Some(ck.clone());
                return ck;
            }
        }
        String::new()
    }

    async fn enter_room_raw(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<(String, String, String)> {
        let rid = DouyinSite.parse_room_id(room_id)?;
        let ck = self.ensure_cookie(cookie).await;
        let url = format!(
            "{}/webcast/room/web/enter/?aid=6383&app_name=douyin_web&live_id=1&device_platform=web&enter_from=web_live&web_rid={rid}",
            self.live_base
        );
        if let Ok(resp) = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &api_headers(&ck),
                None,
                "douyin",
                NetworkMode::Direct,
            )
            .await
        {
            if !resp.body.is_empty() {
                if let Ok(text) = String::from_utf8(resp.body.to_vec()) {
                    if text.trim_start().starts_with('{') {
                        return Ok((rid, ck, text));
                    }
                }
            }
        }
        // Fallback to SSR/RSC room page HTML (works with anonymous ttwid without a_bogus).
        let page_url = format!("{}/{rid}", self.live_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &page_url,
                &api_headers(&ck),
                None,
                "douyin",
                NetworkMode::Direct,
            )
            .await?;
        let html = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "douyin".to_string(),
            message: format!("room page: invalid UTF-8: {e}"),
        })?;
        let room_json = extract_room_json_from_html(&html)?;
        Ok((rid, ck, room_json))
    }

    pub async fn fetch_popular(&self) -> PrismResult<LiveRoomPage> {
        let ck = self.ensure_cookie(None).await;
        let url = format!(
            "{}/webcast/feed/?aid=6383&app_name=douyin_web&need_map=1&is_draw=1&inner_from_drawer=0&enter_source=web_homepage_hot_web_live_card&source_key=web_homepage_hot_web_live_card",
            self.live_base
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &api_headers(&ck),
                None,
                "douyin",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "douyin".to_string(),
            message: format!("feed: invalid UTF-8: {e}"),
        })?;
        parse_feed_json(&text)
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let (rid, _ck, text) = self.enter_room_raw(room_id, cookie).await?;
        let mut snap = DouyinSite::parse_room_json(&text)?;
        if snap.room_id != rid {
            snap.metadata
                .insert("broadcast_room_id".to_string(), snap.room_id.clone());
            snap.room_id = rid;
        }
        Ok(snap)
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let (web_rid, ck, text) = self.enter_room_raw(room_id, cookie).await?;
        let root: Value = serde_json::from_str(&text).map_err(|e| PrismError::Parse {
            platform: "douyin".to_string(),
            message: format!("danmaku room json invalid: {e}"),
        })?;
        let room = root
            .get("data")
            .and_then(|d| d.get("data"))
            .and_then(|a| a.get(0))
            .unwrap_or(&root);
        let broadcast_id = room
            .get("id_str")
            .or_else(|| room.get("id"))
            .and_then(|v| {
                v.as_str()
                    .map(ToString::to_string)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .filter(|s| !s.is_empty() && s != "0")
            .ok_or_else(|| PrismError::Parse {
                platform: "douyin".to_string(),
                message: format!("room `{web_rid}` has no active broadcast room_id"),
            })?;
        let user_id = generate_visitor_id();
        let sig = generate_danmaku_signature(&broadcast_id, &user_id);
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let browser_ver = DOUYIN_USER_AGENT
            .strip_prefix("Mozilla/")
            .unwrap_or(DOUYIN_USER_AGENT);
        let query = format!(
            "app_name=douyin_web&version_code=180800&webcast_sdk_version=1.0.15&update_version_code=1.0.15&compress=gzip&cursor=h-1_t-{now_ms}_r-1_d-1_u-1&host=https%3A%2F%2Flive.douyin.com&aid=6383&live_id=1&did_rule=3&debug=false&maxCacheMessageNumber=20&endpoint=live_pc&support_wrds=1&im_path=%2Fwebcast%2Fim%2Ffetch%2F&user_unique_id={user_id}&device_platform=web&cookie_enabled=true&screen_width=1920&screen_height=1080&browser_language=zh-CN&browser_platform=Win32&browser_name=Mozilla&browser_version={}&browser_online=true&tz_name=Asia%2FShanghai&identity=audience&room_id={broadcast_id}&need_persist_msg_count=15&heartbeatDuration=0&signature={}",
            percent_encode_component(browser_ver),
            percent_encode_component(&sig),
        );
        let urls: Vec<String> = DOUYIN_DANMAKU_HOSTS
            .iter()
            .map(|host| format!("wss://{host}/webcast/im/push/v2/?{query}"))
            .collect();
        let mut headers = BTreeMap::new();
        headers.insert("user-agent".to_string(), DOUYIN_USER_AGENT.to_string());
        headers.insert("origin".to_string(), "https://live.douyin.com".to_string());
        headers.insert(
            "referer".to_string(),
            format!("https://live.douyin.com/{web_rid}"),
        );
        if !ck.trim().is_empty() {
            headers.insert("cookie".to_string(), ck.trim().to_string());
        }
        Ok(DanmakuEndpoint {
            platform_id: "douyin".to_string(),
            room_id: broadcast_id,
            urls,
            token: sig,
            uid: 0,
            buvid: web_rid,
            headers,
        })
    }

    pub async fn search_rooms(&self, keyword: &str, page: u32) -> PrismResult<LiveRoomPage> {
        self.search_rooms_with_cookie(keyword, page, None).await
    }

    pub async fn search_rooms_with_cookie(
        &self,
        keyword: &str,
        page: u32,
        user_cookie: Option<&str>,
    ) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            return Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            });
        }
        let ck = self.ensure_cookie(user_cookie).await;
        let part_url = format!(
            "{}/webcast/web/partition/search/?keyword={}&aid=6383",
            self.live_base,
            percent_encode_component(trimmed)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &part_url,
                &api_headers(&ck),
                None,
                "douyin",
                NetworkMode::Direct,
            )
            .await?;
        let part_root: Value =
            serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
                platform: "douyin".to_string(),
                message: format!("partition search invalid json: {e}"),
            })?;
        let results = part_root
            .get("data")
            .and_then(|d| d.get("SearchResult"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let offset = (page.max(1) - 1) * 15;
        let mut rooms = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for item in results.into_iter().take(3) {
            let Some(p) = item.get("partition") else {
                continue;
            };
            let Some(pid) = p.get("id_str").and_then(Value::as_str) else {
                continue;
            };
            let Some(ptype) = p.get("type").and_then(|v| {
                v.as_i64()
                    .map(|n| n.to_string())
                    .or_else(|| v.as_str().map(ToString::to_string))
            }) else {
                continue;
            };
            let area_name = p.get("title").and_then(Value::as_str).unwrap_or("");
            let url = format!(
                "https://webcast.amemv.com/webcast/web/partition/detail/room/v2/?aid=6383&app_name=douyin_web&live_id=1&device_platform=web&language=zh-CN&partition={pid}&partition_type={ptype}&count=15&offset={offset}"
            );
            let Ok(r) = self
                .client
                .send_request_full(
                    Method::GET,
                    &url,
                    &api_headers(&ck),
                    None,
                    "douyin",
                    NetworkMode::Direct,
                )
                .await
            else {
                continue;
            };
            let Ok(root) = serde_json::from_slice::<Value>(&r.body) else {
                continue;
            };
            if let Some(arr) = root
                .get("data")
                .and_then(|d| d.get("data"))
                .and_then(Value::as_array)
            {
                for entry in arr {
                    let Some(room) = entry.get("room") else {
                        continue;
                    };
                    let owner = room.get("owner");
                    let Some(rid) = [
                        entry.get("web_rid"),
                        owner.and_then(|o| o.get("web_rid")),
                        room.get("id_str"),
                    ]
                    .into_iter()
                    .flatten()
                    .find_map(|v| {
                        v.as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty() && *s != "0")
                            .map(ToString::to_string)
                    }) else {
                        continue;
                    };
                    if !seen.insert(rid.clone()) {
                        continue;
                    }
                    let title = room
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let creator_name = owner
                        .and_then(|o| o.get("nickname"))
                        .and_then(Value::as_str)
                        .unwrap_or(&rid)
                        .to_string();
                    let cover_url = room
                        .get("cover")
                        .and_then(|c| c.get("url_list"))
                        .and_then(|a| a.get(0))
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                    let tag = entry
                        .get("tag_name")
                        .and_then(Value::as_str)
                        .unwrap_or(area_name);
                    rooms.push(RoomSnapshot {
                        platform_id: "douyin".to_string(),
                        room_id: rid,
                        title: title.clone(),
                        creator_name,
                        cover_url,
                        is_live: true,
                        domain: DomainClassifier::classify(tag, &[title]),
                        aspect: AspectProfile::Auto,
                        language: Some("zh".to_string()),
                        content_rating: ContentRating::General,
                        tags: if tag.is_empty() {
                            vec![]
                        } else {
                            vec![tag.to_string()]
                        },
                        metadata: BTreeMap::new(),
                    });
                }
            }
        }
        let has_more = !rooms.is_empty();
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let (rid, ck, text) = self.enter_room_raw(room_id, cookie).await?;
        let mut res = parse_enter_room_play_resolution(&text, &rid, &ck)?;
        if let Some(wanted) = quality_id {
            if res.qualities.iter().any(|q| q.id == wanted) && res.applied_quality_id != wanted {
                res.applied_quality_id = wanted.to_string();
                let root: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                let stream_url = first_stream_url_object(&root);
                if let Some(su) = stream_url {
                    let m_headers = media_headers(&rid, &ck);
                    let mut selected_lines = Vec::new();
                    if let Some(raw_sd) = su
                        .get("live_core_sdk_data")
                        .and_then(|l| l.get("pull_data"))
                        .and_then(|p| p.get("stream_data"))
                        .and_then(parse_json_or_obj)
                    {
                        if let Some(data_map) = raw_sd.get("data").and_then(Value::as_object) {
                            for (k, entry) in data_map {
                                if !k.eq_ignore_ascii_case(wanted) {
                                    continue;
                                }
                                if let Some(main) = entry.get("main") {
                                    for (fk, fmt, suf) in [
                                        ("flv", StreamFormat::Flv, "flv"),
                                        ("hls", StreamFormat::Hls, "hls"),
                                    ] {
                                        if let Some(u) = main
                                            .get(fk)
                                            .and_then(Value::as_str)
                                            .filter(|s| !s.is_empty())
                                        {
                                            selected_lines.push(PlayLine {
                                                line_id: format!("{wanted}|{suf}"),
                                                url: u.to_string(),
                                                format: fmt,
                                                codec: None,
                                                headers: m_headers.clone(),
                                                expires_at_ms: None,
                                            });
                                        }
                                    }
                                }
                            }
                        }
                    }
                    for (field, format, suffix) in [
                        ("flv_pull_url", StreamFormat::Flv, "flv"),
                        ("hls_pull_url_map", StreamFormat::Hls, "hls"),
                    ] {
                        if let Some(u) = su
                            .get(field)
                            .and_then(Value::as_object)
                            .and_then(|m| {
                                m.iter()
                                    .find(|(k, _)| k.eq_ignore_ascii_case(wanted))
                                    .map(|(_, v)| v)
                            })
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            if !selected_lines.iter().any(|l| l.url == u) {
                                selected_lines.push(PlayLine {
                                    line_id: format!("{wanted}|{suffix}"),
                                    url: u.to_string(),
                                    format,
                                    codec: None,
                                    headers: m_headers.clone(),
                                    expires_at_ms: None,
                                });
                            }
                        }
                    }
                    if !selected_lines.is_empty() {
                        res.lines = selected_lines;
                    }
                }
            }
        }
        Ok(res)
    }
}

pub struct DouyinSite;

impl DouyinSite {
    /// Normalizes a Douyin web room JSON payload, auto-detecting vertical 9:16 portrait rooms
    /// (common for travel, outdoor, dance, and singing streams).
    pub fn parse_room_json(json_str: &str) -> PrismResult<RoomSnapshot> {
        let root: Value = serde_json::from_str(json_str).map_err(|e| PrismError::Parse {
            platform: "douyin".to_string(),
            message: format!("invalid json: {e}"),
        })?;

        let room = root
            .get("data")
            .and_then(|d| d.get("data"))
            .and_then(|arr| arr.get(0))
            .unwrap_or(&root);

        let room_id = room
            .get("id_str")
            .or_else(|| room.get("web_rid"))
            .and_then(Value::as_str)
            .ok_or_else(|| PrismError::Parse {
                platform: "douyin".to_string(),
                message: "missing `id_str`/`web_rid`".to_string(),
            })?
            .to_string();

        let title = room
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let creator_name = room
            .get("owner")
            .and_then(|o| o.get("nickname"))
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();
        let is_live = room.get("status").and_then(Value::as_i64) == Some(2);

        let partition = room
            .get("partition_road_map")
            .and_then(|p| p.get("partition"))
            .and_then(|p| p.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let domain = DomainClassifier::classify(partition, std::slice::from_ref(&title));

        // Detect portrait vs landscape from stream resolution when available
        let width = room
            .get("stream_url")
            .and_then(|s| s.get("width"))
            .and_then(Value::as_u64);
        let height = room
            .get("stream_url")
            .and_then(|s| s.get("height"))
            .and_then(Value::as_u64);
        let aspect = match (width, height) {
            (Some(w), Some(h)) if h > w => AspectProfile::Portrait9x16,
            (Some(w), Some(h)) if w > h => AspectProfile::Landscape16x9,
            _ => AspectProfile::Auto,
        };

        Ok(RoomSnapshot {
            platform_id: "douyin".to_string(),
            room_id,
            title,
            creator_name,
            cover_url: None,
            is_live,
            domain,
            aspect,
            language: Some("zh".to_string()),
            content_rating: ContentRating::General,
            tags: if partition.is_empty() {
                vec![]
            } else {
                vec![partition.to_string()]
            },
            metadata: BTreeMap::new(),
        })
    }
}

impl LiveSite for DouyinSite {
    fn platform_id(&self) -> &'static str {
        "douyin"
    }

    fn display_name(&self) -> &'static str {
        "抖音"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "live.douyin.com" && !host.ends_with(".live.douyin.com") {
            return None;
        }
        let seg = parsed.path_segments()?.find(|s| !s.is_empty())?;
        let rid: String = seg
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if rid.is_empty() {
            None
        } else {
            Some(rid)
        }
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim();
        if !trimmed.is_empty()
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "douyin".to_string(),
            message: format!("invalid douyin web_rid: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core_types::ContentDomain;

    #[test]
    fn detects_vertical_dance_stream_on_douyin() {
        let fixture = r#"{
            "data": {
                "data": [{
                    "id_str": "80017709309",
                    "title": "古典舞排练现场",
                    "status": 2,
                    "owner": { "nickname": "舞者清欢" },
                    "partition_road_map": { "partition": { "title": "舞蹈" } },
                    "stream_url": { "width": 720, "height": 1280 }
                }]
            }
        }"#;
        let snap = DouyinSite::parse_room_json(fixture).unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.domain, ContentDomain::DanceStage);
        assert_eq!(snap.aspect, AspectProfile::Portrait9x16);
    }

    #[test]
    fn extracts_ttwid_and_parses_enter_room_play_urls() {
        let ck = extract_ttwid_from_cookies(&[
            "ttwid=abc123; Path=/; HttpOnly".to_string(),
            "other=1; Path=/".to_string(),
            "UIFID_TEMP=xyz; Path=/".to_string(),
        ])
        .unwrap();
        assert_eq!(ck, "ttwid=abc123; UIFID_TEMP=xyz");

        let json = r#"{
            "data": {
                "data": [{
                    "id_str": "80017709309",
                    "stream_url": {
                        "flv_pull_url": {
                            "FULL_HD1": "https://pull.douyincdn.com/hd.flv",
                            "SD1": "https://pull.douyincdn.com/sd.flv"
                        },
                        "hls_pull_url_map": {
                            "FULL_HD1": "https://pull.douyincdn.com/hd.m3u8"
                        }
                    }
                }]
            }
        }"#;
        let res = parse_enter_room_play_resolution(json, "80017709309", &ck).unwrap();
        assert_eq!(res.applied_quality_id, "FULL_HD1");
        assert_eq!(res.lines.len(), 2);
        assert_eq!(res.lines[0].format, StreamFormat::Flv);
        assert_eq!(res.lines[1].format, StreamFormat::Hls);
    }

    #[test]
    fn extracts_rsc_room_json_with_text_ref_and_parses_feed() {
        let sd = r#"{"data":{"origin":{"main":{"flv":"https://pull.douyincdn.com/orig.flv","hls":"https://pull.douyincdn.com/orig.m3u8"}}}}"#;
        let sd_len = sd.len();
        let chunk1 = format!("13:T{sd_len:x},{sd}");
        let chunk2 = r#"14:["$",{"roomStore":{"roomInfo":{"room":{"id_str":"12345","title":"测试房间","status":2,"owner":{"nickname":"主播A"},"stream_url":{"live_core_sdk_data":{"pull_data":{"stream_data":"$13"}}}}}}}]"#;
        let html = format!(
            r#"<script>self.__pace_f.push([1,{}])</script><script>self.__pace_f.push([1,{}])</script>"#,
            serde_json::to_string(&chunk1).unwrap(),
            serde_json::to_string(&chunk2).unwrap()
        );
        let room_json = extract_room_json_from_html(&html).unwrap();
        let snap = DouyinSite::parse_room_json(&room_json).unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.creator_name, "主播A");
        let play = parse_enter_room_play_resolution(&room_json, "547977714661", "").unwrap();
        assert_eq!(play.applied_quality_id, "ORIGIN");
        assert_eq!(play.lines[0].url, "https://pull.douyincdn.com/orig.flv");

        let feed = r#"{"data":[{"web_rid":"547977714661","data":{"title":"Live","owner":{"nickname":"主播B"},"tag_name":"户外"}}]}"#;
        let page = parse_feed_json(feed).unwrap();
        assert_eq!(page.rooms.len(), 1);
        assert_eq!(page.rooms[0].room_id, "547977714661");
    }
}
