use std::collections::{BTreeMap, HashMap, HashSet};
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
use url::Url;

use crate::crypto::{md5_hex, percent_encode_component};
use crate::{DomainClassifier, LiveSite};

pub const BILIBILI_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/138.0.0.0 Safari/537.36";
pub const BILIBILI_DANMAKU_GATEWAY: &str = "wss://broadcastlv.chat.bilibili.com/sub";
const SESSION_LIFETIME_MS: i64 = 6 * 60 * 60 * 1000;

const WBI_MIXIN_TABLE: [usize; 64] = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19, 29,
    28, 14, 39, 12, 38, 41, 13, 37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4, 22, 25,
    54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
];

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn json_u64(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_i64().and_then(|n| u64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
}

fn normalize_cover(v: Option<&Value>) -> Option<String> {
    let raw = v.and_then(Value::as_str)?.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.starts_with("//") {
        Some(format!("https:{raw}"))
    } else {
        Some(raw.to_string())
    }
}

fn parse_expires_ms(url: &str) -> Option<i64> {
    let parsed = Url::parse(url).ok()?;
    for (k, v) in parsed.query_pairs() {
        if k == "expires" {
            let secs = v.parse::<i64>().ok()?;
            if secs > 0 {
                return Some(secs.saturating_mul(1000));
            }
        }
    }
    None
}

fn build_cookie_header(login_cookie: &str, guest: Option<&(String, String)>) -> String {
    let trimmed = login_cookie.trim();
    if trimmed.is_empty() {
        return match guest {
            Some((b3, b4)) => format!("buvid3={b3};buvid4={b4};"),
            None => String::new(),
        };
    }
    if trimmed.contains("buvid3=") {
        return trimmed.to_string();
    }
    match guest {
        Some((b3, b4)) => {
            if trimmed.ends_with(';') {
                format!("{trimmed}buvid3={b3};buvid4={b4};")
            } else {
                format!("{trimmed};buvid3={b3};buvid4={b4};")
            }
        }
        None => trimmed.to_string(),
    }
}

fn api_headers(cookie: &str) -> HashMap<String, String> {
    let mut headers = HashMap::new();
    headers.insert("user-agent".to_string(), BILIBILI_USER_AGENT.to_string());
    headers.insert(
        "referer".to_string(),
        "https://live.bilibili.com/".to_string(),
    );
    if !cookie.is_empty() {
        headers.insert("cookie".to_string(), cookie.to_string());
    }
    headers
}

fn media_headers(long_room_id: &str, cookie: &str) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    headers.insert("user-agent".to_string(), BILIBILI_USER_AGENT.to_string());
    headers.insert(
        "origin".to_string(),
        "https://live.bilibili.com".to_string(),
    );
    headers.insert(
        "referer".to_string(),
        format!("https://live.bilibili.com/{long_room_id}"),
    );
    if !cookie.trim().is_empty() {
        headers.insert("cookie".to_string(), cookie.trim().to_string());
    }
    headers
}

fn extract_dede_user_id(cookie: &str) -> u64 {
    for part in cookie.split(';') {
        if let Some((k, v)) = part.split_once('=') {
            if k.trim().eq_ignore_ascii_case("DedeUserID") {
                if let Ok(uid) = v.trim().parse::<u64>() {
                    return uid;
                }
            }
        }
    }
    0
}

fn extract_buvid3(cookie: &str) -> String {
    for part in cookie.split(';') {
        if let Some((k, v)) = part.split_once('=') {
            if k.trim().eq_ignore_ascii_case("buvid3") {
                let val = v.trim();
                if !val.is_empty() {
                    return val.to_string();
                }
            }
        }
    }
    String::new()
}

/// Computes the 32-character WBI mixin key from `img_key` and `sub_key`.
pub fn wbi_mixin_key(img_key: &str, sub_key: &str) -> PrismResult<String> {
    let origin = format!("{img_key}{sub_key}");
    let bytes = origin.as_bytes();
    if bytes.len() < 64 {
        return Err(PrismError::Parse {
            platform: "bilibili".to_string(),
            message: format!("WBI keys too short ({} chars)", bytes.len()),
        });
    }
    let mut out = String::with_capacity(32);
    for &idx in WBI_MIXIN_TABLE.iter().take(32) {
        if let Some(&b) = bytes.get(idx) {
            out.push(b as char);
        }
    }
    Ok(out)
}

/// Builds a WBI-signed query string with `wts` and `w_rid` (MD5 of sorted query + mixin key).
pub fn wbi_sign_query(
    params: &[(&str, &str)],
    img_key: &str,
    sub_key: &str,
    wts: i64,
) -> PrismResult<String> {
    let mixin = wbi_mixin_key(img_key, sub_key)?;
    let mut all: BTreeMap<String, String> = BTreeMap::new();
    for &(k, v) in params {
        all.insert(k.to_string(), v.to_string());
    }
    all.insert("wts".to_string(), wts.to_string());

    let query = all
        .iter()
        .map(|(k, v)| {
            let filtered: String = v
                .chars()
                .filter(|c| !matches!(c, '!' | '\'' | '(' | ')' | '*'))
                .collect();
            format!(
                "{}={}",
                percent_encode_component(k),
                percent_encode_component(&filtered)
            )
        })
        .collect::<Vec<_>>()
        .join("&");

    let w_rid = md5_hex(format!("{query}{mixin}").as_bytes());
    Ok(format!("{query}&w_rid={w_rid}"))
}

fn check_envelope(body: &str, what: &str) -> PrismResult<Value> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "bilibili".to_string(),
        message: format!("{what}: invalid json: {e}"),
    })?;
    let code = root.get("code").and_then(json_i64).unwrap_or(-1);
    if code == -352 {
        return Err(PrismError::SecurityPolicy(format!(
            "bilibili {what}: risk control -352"
        )));
    }
    if code != 0 {
        let msg = root.get("message").and_then(Value::as_str).unwrap_or("");
        return Err(PrismError::Parse {
            platform: "bilibili".to_string(),
            message: format!("{what}: code {code} {msg}").trim().to_string(),
        });
    }
    Ok(root)
}

fn parse_wbi_keys_from_nav(body: &str) -> PrismResult<(String, String)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "bilibili".to_string(),
        message: format!("nav: invalid json: {e}"),
    })?;
    let wbi_img = root
        .get("data")
        .and_then(|d| d.get("wbi_img"))
        .ok_or_else(|| PrismError::Parse {
            platform: "bilibili".to_string(),
            message: "nav: missing data.wbi_img".to_string(),
        })?;
    let extract_key = |field: &str| -> Option<String> {
        let s = wbi_img.get(field)?.as_str()?;
        let name = s.rsplit('/').next()?.split('.').next()?;
        if name.is_empty() {
            None
        } else {
            Some(name.to_string())
        }
    };
    let img_key = extract_key("img_url").ok_or_else(|| PrismError::Parse {
        platform: "bilibili".to_string(),
        message: "nav: missing img_url key".to_string(),
    })?;
    let sub_key = extract_key("sub_url").ok_or_else(|| PrismError::Parse {
        platform: "bilibili".to_string(),
        message: "nav: missing sub_url key".to_string(),
    })?;
    Ok((img_key, sub_key))
}

fn parse_buvid_from_spi(body: &str) -> PrismResult<(String, String)> {
    let root = check_envelope(body, "finger/spi")?;
    let data = root.get("data").ok_or_else(|| PrismError::Parse {
        platform: "bilibili".to_string(),
        message: "finger/spi: missing data".to_string(),
    })?;
    let b3 = data
        .get("b_3")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PrismError::Parse {
            platform: "bilibili".to_string(),
            message: "finger/spi: missing b_3".to_string(),
        })?;
    let b4 = data.get("b_4").and_then(Value::as_str).unwrap_or("");
    Ok((b3.to_string(), b4.to_string()))
}

struct CandidateLine {
    url: String,
    host: String,
    qn: i64,
    protocol: String,
    format_name: String,
    codec: Option<String>,
    stream_format: StreamFormat,
}

fn format_rank(fmt: &str) -> u8 {
    match fmt {
        "flv" => 0,
        "ts" => 1,
        "fmp4" => 2,
        _ => 3,
    }
}

fn default_qn_label(qn: i64) -> String {
    match qn {
        30000 => "杜比".to_string(),
        20000 => "4K".to_string(),
        15000 => "2K".to_string(),
        10000 => "原画".to_string(),
        400 => "蓝光".to_string(),
        250 => "超清".to_string(),
        150 => "高清".to_string(),
        80 => "流畅".to_string(),
        _ => format!("QN {qn}"),
    }
}

/// Parses a `getRoomPlayInfo` JSON response into a sorted [`PlayResolution`].
pub fn parse_play_info_json(
    body: &str,
    requested_qn: i64,
    long_room_id: &str,
    cookie: &str,
) -> PrismResult<PlayResolution> {
    let root = check_envelope(body, "getRoomPlayInfo")?;
    let data = root.get("data").ok_or_else(|| PrismError::Parse {
        platform: "bilibili".to_string(),
        message: "getRoomPlayInfo: missing data".to_string(),
    })?;
    let playurl = data
        .get("playurl_info")
        .and_then(|p| p.get("playurl"))
        .ok_or_else(|| PrismError::Parse {
            platform: "bilibili".to_string(),
            message: "getRoomPlayInfo: stream unavailable (missing playurl)".to_string(),
        })?;

    let mut qn_names: HashMap<i64, String> = HashMap::new();
    if let Some(arr) = playurl.get("g_qn_desc").and_then(Value::as_array) {
        for item in arr {
            if let (Some(qn), Some(desc)) = (
                item.get("qn").and_then(json_i64),
                item.get("desc").and_then(Value::as_str),
            ) {
                qn_names.insert(qn, desc.to_string());
            }
        }
    }

    let mut qn_codes: HashSet<i64> = HashSet::new();
    let mut candidates: Vec<CandidateLine> = Vec::new();

    if let Some(streams) = playurl.get("stream").and_then(Value::as_array) {
        for stream in streams {
            let protocol = stream
                .get("protocol_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let Some(formats) = stream.get("format").and_then(Value::as_array) else {
                continue;
            };
            for format in formats {
                let format_name = format
                    .get("format_name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let stream_format = match format_name.as_str() {
                    "flv" => StreamFormat::Flv,
                    "ts" | "fmp4" => StreamFormat::Hls,
                    _ => continue,
                };
                let Some(codecs) = format.get("codec").and_then(Value::as_array) else {
                    continue;
                };
                for codec_obj in codecs {
                    if let Some(accept) = codec_obj.get("accept_qn").and_then(Value::as_array) {
                        for raw_qn in accept {
                            if let Some(qn) = json_i64(raw_qn).filter(|&q| q > 0) {
                                qn_codes.insert(qn);
                            }
                        }
                    }
                    let current_qn = match codec_obj.get("current_qn").and_then(json_i64) {
                        Some(q) if q > 0 => {
                            qn_codes.insert(q);
                            q
                        }
                        _ => continue,
                    };
                    let base_url = match codec_obj.get("base_url").and_then(Value::as_str) {
                        Some(b) if !b.is_empty() => b,
                        _ => continue,
                    };
                    let codec = codec_obj
                        .get("codec_name")
                        .and_then(Value::as_str)
                        .map(|s| s.to_ascii_lowercase());
                    let Some(url_infos) = codec_obj.get("url_info").and_then(Value::as_array)
                    else {
                        continue;
                    };
                    for info in url_infos {
                        let host = info
                            .get("host")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        let extra = info
                            .get("extra")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        let full = format!("{host}{base_url}{extra}");
                        let Ok(parsed) = Url::parse(&full) else {
                            continue;
                        };
                        if !matches!(parsed.scheme(), "http" | "https") {
                            continue;
                        }
                        let Some(h) = parsed.host_str() else {
                            continue;
                        };
                        candidates.push(CandidateLine {
                            url: full,
                            host: h.to_string(),
                            qn: current_qn,
                            protocol: protocol.clone(),
                            format_name: format_name.clone(),
                            codec: codec.clone(),
                            stream_format,
                        });
                    }
                }
            }
        }
    }

    let mut qn_sorted: Vec<i64> = qn_codes.into_iter().collect();
    qn_sorted.sort_by(|a, b| b.cmp(a));
    let qualities: Vec<PlayQuality> = qn_sorted
        .into_iter()
        .map(|qn| PlayQuality {
            id: qn.to_string(),
            label: qn_names
                .get(&qn)
                .cloned()
                .unwrap_or_else(|| default_qn_label(qn)),
            sort_order: i32::try_from(qn).unwrap_or(i32::MAX),
            codec: None,
        })
        .collect();

    if candidates.is_empty() {
        return Ok(PlayResolution {
            platform_id: "bilibili".to_string(),
            room_id: long_room_id.to_string(),
            applied_quality_id: requested_qn.to_string(),
            qualities,
            lines: vec![],
        });
    }

    candidates.sort_by(|a, b| {
        (a.qn != requested_qn)
            .cmp(&(b.qn != requested_qn))
            .then_with(|| (a.protocol != "http_stream").cmp(&(b.protocol != "http_stream")))
            .then_with(|| format_rank(&a.format_name).cmp(&format_rank(&b.format_name)))
            .then_with(|| {
                (a.codec.as_deref() != Some("avc")).cmp(&(b.codec.as_deref() != Some("avc")))
            })
            .then_with(|| a.url.contains("mcdn").cmp(&b.url.contains("mcdn")))
            .then_with(|| a.url.cmp(&b.url))
    });

    let first_qn = candidates[0].qn;
    let first_codec = candidates[0].codec.clone();
    let headers = media_headers(long_room_id, cookie);
    let mut seen = HashSet::new();
    let lines: Vec<PlayLine> = candidates
        .into_iter()
        .filter(|c| c.qn == first_qn && c.codec == first_codec && seen.insert(c.url.clone()))
        .map(|c| {
            let expires_at_ms = parse_expires_ms(&c.url);
            let codec_str = c.codec.as_deref().unwrap_or("");
            PlayLine {
                line_id: format!("{}|{}|{}|{codec_str}", c.host, c.protocol, c.format_name),
                url: c.url,
                format: c.stream_format,
                codec: c.codec,
                headers: headers.clone(),
                expires_at_ms,
            }
        })
        .collect();

    Ok(PlayResolution {
        platform_id: "bilibili".to_string(),
        room_id: long_room_id.to_string(),
        applied_quality_id: first_qn.to_string(),
        qualities,
        lines,
    })
}

/// Parses a `getDanmuInfo` JSON payload into a [`DanmakuEndpoint`].
pub fn parse_danmaku_info_json(
    body: &str,
    long_room_id: &str,
    uid: u64,
    buvid: &str,
    cookie: &str,
) -> PrismResult<DanmakuEndpoint> {
    let root = check_envelope(body, "getDanmuInfo")?;
    let data = root.get("data").ok_or_else(|| PrismError::Parse {
        platform: "bilibili".to_string(),
        message: "getDanmuInfo: missing data".to_string(),
    })?;
    let token = data
        .get("token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PrismError::Parse {
            platform: "bilibili".to_string(),
            message: "getDanmuInfo: empty token".to_string(),
        })?
        .to_string();

    let mut urls = vec![BILIBILI_DANMAKU_GATEWAY.to_string()];
    if let Some(hosts) = data.get("host_list").and_then(Value::as_array) {
        for item in hosts {
            let Some(host) = item.get("host").and_then(Value::as_str) else {
                continue;
            };
            let port = item.get("wss_port").and_then(json_u64).unwrap_or(443);
            let ep = if port == 443 {
                format!("wss://{host}/sub")
            } else {
                format!("wss://{host}:{port}/sub")
            };
            if !urls.contains(&ep) {
                urls.push(ep);
            }
        }
    }

    Ok(DanmakuEndpoint {
        platform_id: "bilibili".to_string(),
        room_id: long_room_id.to_string(),
        urls,
        token,
        uid,
        buvid: buvid.to_string(),
        headers: media_headers(long_room_id, cookie),
    })
}

fn strip_em_tags(input: &str) -> String {
    input
        .replace("<em class=\"keyword\">", "")
        .replace("</em>", "")
}

fn parse_list_room(item: &Value) -> Option<RoomSnapshot> {
    let room_id = item
        .get("roomid")
        .or_else(|| item.get("room_id"))
        .and_then(json_i64)
        .filter(|&id| id > 0)?
        .to_string();
    let title = strip_em_tags(item.get("title").and_then(Value::as_str).unwrap_or(""));
    let creator_name = item
        .get("uname")
        .and_then(Value::as_str)
        .unwrap_or(&room_id)
        .to_string();
    let area = strip_em_tags(
        item.get("area_name")
            .or_else(|| item.get("cate_name"))
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let parent = strip_em_tags(
        item.get("parent_name")
            .or_else(|| item.get("parent_area_name"))
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let combined = format!("{parent} {area}");
    let cover_url = normalize_cover(
        item.get("cover")
            .or_else(|| item.get("user_cover"))
            .or_else(|| item.get("system_cover")),
    );
    let is_live = item
        .get("live_status")
        .and_then(json_i64)
        .map(|s| s == 1)
        .unwrap_or(true);
    let mut tags = Vec::new();
    if !parent.is_empty() {
        tags.push(parent);
    }
    if !area.is_empty() {
        tags.push(area);
    }
    Some(RoomSnapshot {
        platform_id: "bilibili".to_string(),
        room_id,
        title,
        creator_name,
        cover_url,
        is_live,
        domain: DomainClassifier::classify(&combined, &[]),
        aspect: AspectProfile::Auto,
        language: Some("zh".to_string()),
        content_rating: ContentRating::General,
        tags,
        metadata: BTreeMap::new(),
    })
}

/// Parses Bilibili `getListByAreaID` or `getMoreRecList` responses.
pub fn parse_room_list_json(body: &str) -> PrismResult<LiveRoomPage> {
    let root = check_envelope(body, "room list")?;
    let data = root.get("data").ok_or_else(|| PrismError::Parse {
        platform: "bilibili".to_string(),
        message: "room list: missing data".to_string(),
    })?;
    let list = data
        .get("list")
        .or_else(|| data.get("recommend_room_list"))
        .or_else(|| data.as_array().map(|_| data))
        .and_then(Value::as_array)
        .ok_or_else(|| PrismError::Parse {
            platform: "bilibili".to_string(),
            message: "room list: missing list array".to_string(),
        })?;
    let rooms: Vec<RoomSnapshot> = list.iter().filter_map(parse_list_room).collect();
    let has_more = match data.get("has_more") {
        Some(Value::Bool(b)) => *b && !rooms.is_empty(),
        Some(v) => json_i64(v).map(|n| n != 0).unwrap_or(!rooms.is_empty()) && !rooms.is_empty(),
        None => !rooms.is_empty(),
    };
    Ok(LiveRoomPage { rooms, has_more })
}

/// Parses Bilibili live search (`/x/web-interface/search/type?search_type=live`).
pub fn parse_search_json(body: &str) -> PrismResult<LiveRoomPage> {
    let root = check_envelope(body, "search")?;
    let data = root.get("data").ok_or_else(|| PrismError::Parse {
        platform: "bilibili".to_string(),
        message: "search: missing data".to_string(),
    })?;
    let list = data
        .get("result")
        .and_then(|r| {
            r.as_array()
                .or_else(|| r.get("live_room").and_then(Value::as_array))
        })
        .ok_or_else(|| PrismError::Parse {
            platform: "bilibili".to_string(),
            message: "search: missing result array".to_string(),
        })?;
    let rooms: Vec<RoomSnapshot> = list.iter().filter_map(parse_list_room).collect();
    let num_pages = data.get("numPages").and_then(json_i64).unwrap_or(0);
    let page = data.get("page").and_then(json_i64).unwrap_or(1);
    let has_more = !rooms.is_empty() && (num_pages == 0 || page < num_pages);
    Ok(LiveRoomPage { rooms, has_more })
}

fn parse_info_by_room_json(body: &str) -> PrismResult<(RoomSnapshot, String)> {
    let root = check_envelope(body, "getInfoByRoom")?;
    let data = root.get("data").ok_or_else(|| PrismError::Parse {
        platform: "bilibili".to_string(),
        message: "getInfoByRoom: missing data".to_string(),
    })?;
    let room_info = data.get("room_info").ok_or_else(|| PrismError::Parse {
        platform: "bilibili".to_string(),
        message: "getInfoByRoom: missing room_info".to_string(),
    })?;
    let room_id = room_info
        .get("room_id")
        .and_then(json_i64)
        .filter(|&id| id > 0)
        .ok_or_else(|| PrismError::Parse {
            platform: "bilibili".to_string(),
            message: "getInfoByRoom: missing room_id".to_string(),
        })?
        .to_string();
    let title = room_info
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let creator_name = data
        .get("anchor_info")
        .and_then(|a| a.get("base_info"))
        .and_then(|b| b.get("uname"))
        .and_then(Value::as_str)
        .unwrap_or(&room_id)
        .to_string();
    let is_live = room_info.get("live_status").and_then(json_i64) == Some(1);
    let parent = room_info
        .get("parent_area_name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let area = room_info
        .get("area_name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let combined = format!("{parent} {area}");
    let cover_url = normalize_cover(room_info.get("cover").or_else(|| room_info.get("keyframe")));
    let mut tags = Vec::new();
    if !parent.is_empty() {
        tags.push(parent.to_string());
    }
    if !area.is_empty() {
        tags.push(area.to_string());
    }
    let snapshot = RoomSnapshot {
        platform_id: "bilibili".to_string(),
        room_id: room_id.clone(),
        title,
        creator_name,
        cover_url,
        is_live,
        domain: DomainClassifier::classify(&combined, &[]),
        aspect: AspectProfile::Auto,
        language: Some("zh".to_string()),
        content_rating: ContentRating::General,
        tags,
        metadata: BTreeMap::new(),
    };
    Ok((snapshot, room_id))
}

#[derive(Default)]
struct BilibiliSession {
    guest_buvid: Option<(String, String)>,
    wbi_keys: Option<(String, String, i64)>,
}

/// Async live adapter for Bilibili with cached guest buvid, 6h WBI key cache, and `-352` retry.
pub struct BilibiliAdapter {
    client: Arc<StealthTlsClient>,
    live_api_base: String,
    api_base: String,
    session: Mutex<BilibiliSession>,
}

impl BilibiliAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self::with_base_urls(
            client,
            "https://api.live.bilibili.com",
            "https://api.bilibili.com",
        )
    }

    pub fn with_base_urls(
        client: Arc<StealthTlsClient>,
        live_api_base: impl Into<String>,
        api_base: impl Into<String>,
    ) -> Self {
        Self {
            client,
            live_api_base: live_api_base.into().trim_end_matches('/').to_string(),
            api_base: api_base.into().trim_end_matches('/').to_string(),
            session: Mutex::new(BilibiliSession::default()),
        }
    }

    async fn get_text(&self, url: &str, cookie: &str) -> PrismResult<String> {
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                url,
                &api_headers(cookie),
                None,
                "bilibili",
                NetworkMode::Direct,
            )
            .await?;
        String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "bilibili".to_string(),
            message: format!("invalid UTF-8 response: {e}"),
        })
    }

    async fn ensure_guest_buvid(&self, login_cookie: &str) -> Option<(String, String)> {
        if login_cookie.contains("buvid3=") {
            return None;
        }
        if let Some(cached) = self.session.lock().guest_buvid.clone() {
            return Some(cached);
        }
        let url = format!("{}/x/frontend/finger/spi", self.api_base);
        let body = self.get_text(&url, login_cookie).await.ok()?;
        let pair = parse_buvid_from_spi(&body).ok()?;
        self.session.lock().guest_buvid = Some(pair.clone());
        Some(pair)
    }

    async fn ensure_wbi_keys(
        &self,
        cookie: &str,
        force_renew: bool,
    ) -> PrismResult<(String, String)> {
        let now = now_ms();
        if !force_renew {
            if let Some((img, sub, fetched)) = self.session.lock().wbi_keys.clone() {
                if now.saturating_sub(fetched) < SESSION_LIFETIME_MS {
                    return Ok((img, sub));
                }
            }
        }
        let url = format!("{}/x/web-interface/nav", self.api_base);
        let body = self.get_text(&url, cookie).await?;
        let keys = parse_wbi_keys_from_nav(&body)?;
        self.session.lock().wbi_keys = Some((keys.0.clone(), keys.1.clone(), now));
        Ok(keys)
    }

    async fn signed_live_get(
        &self,
        path: &str,
        params: &[(&str, &str)],
        login_cookie: &str,
    ) -> PrismResult<(String, String)> {
        for attempt in 0..2 {
            let renew = attempt > 0;
            if renew {
                let mut guard = self.session.lock();
                guard.guest_buvid = None;
                guard.wbi_keys = None;
            }
            let guest = self.ensure_guest_buvid(login_cookie).await;
            let cookie = build_cookie_header(login_cookie, guest.as_ref());
            let (img_key, sub_key) = self.ensure_wbi_keys(&cookie, renew).await?;
            let wts = now_ms() / 1000;
            let signed_query = wbi_sign_query(params, &img_key, &sub_key, wts)?;
            let url = format!("{}{path}?{signed_query}", self.live_api_base);
            let body = self.get_text(&url, &cookie).await?;
            if let Err(PrismError::SecurityPolicy(_)) = check_envelope(&body, path) {
                if attempt == 0 {
                    continue;
                }
                return Err(PrismError::SecurityPolicy(format!(
                    "bilibili {path}: risk control -352 after retry"
                )));
            }
            return Ok((body, cookie));
        }
        Err(PrismError::SecurityPolicy(
            "bilibili signed request exhausted retries".to_string(),
        ))
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let id = BilibiliSite.parse_room_id(room_id)?;
        let (body, _) = self
            .signed_live_get(
                "/xlive/web-room/v1/index/getInfoByRoom",
                &[("room_id", &id)],
                cookie.unwrap_or(""),
            )
            .await?;
        Ok(parse_info_by_room_json(&body)?.0)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let id = BilibiliSite.parse_room_id(room_id)?;
        let login_cookie = cookie.unwrap_or("");
        let guest = self.ensure_guest_buvid(login_cookie).await;
        let full_cookie = build_cookie_header(login_cookie, guest.as_ref());
        let qn = quality_id
            .and_then(|q| q.parse::<i64>().ok())
            .unwrap_or(10000);
        let url = format!(
            "{}/xlive/web-room/v2/index/getRoomPlayInfo?room_id={id}&protocol=0,1&format=0,1,2&codec=0,1&qn={qn}&platform=web&ptype=8&dolby=5&panorama=1",
            self.live_api_base
        );
        let body = self.get_text(&url, &full_cookie).await?;
        parse_play_info_json(&body, qn, &id, &full_cookie)
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let id = BilibiliSite.parse_room_id(room_id)?;
        let login_cookie = cookie.unwrap_or("");
        let (body, full_cookie) = self
            .signed_live_get(
                "/xlive/web-room/v1/index/getDanmuInfo",
                &[("id", &id), ("type", "0")],
                login_cookie,
            )
            .await?;
        let uid = extract_dede_user_id(&full_cookie);
        let buvid = extract_buvid3(&full_cookie);
        parse_danmaku_info_json(&body, &id, uid, &buvid, &full_cookie)
    }

    pub async fn fetch_popular(&self, page: u32, page_size: u32) -> PrismResult<LiveRoomPage> {
        let p = page.max(1);
        let size = page_size.clamp(1, 30);
        let primary_url = format!(
            "{}/room/v1/Area/getListByAreaID?areaId=0&parent_area_id=0&sort=online&pageSize={size}&page={p}",
            self.live_api_base
        );
        let guest = self.ensure_guest_buvid("").await;
        let cookie = build_cookie_header("", guest.as_ref());
        if let Ok(body) = self.get_text(&primary_url, &cookie).await {
            if let Ok(res) = parse_room_list_json(&body) {
                return Ok(res);
            }
        }
        let fallback_url = format!(
            "{}/xlive/web-interface/v1/webMain/getMoreRecList?platform=web&page={p}",
            self.live_api_base
        );
        let body = self.get_text(&fallback_url, &cookie).await?;
        parse_room_list_json(&body)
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
        let p = page.max(1);
        let encoded = percent_encode_component(trimmed);
        let url = format!(
            "{}/x/web-interface/search/type?search_type=live&cover_type=user_cover&keyword={encoded}&page={p}",
            self.api_base
        );
        let raw_ck = user_cookie.unwrap_or("");
        let guest = self.ensure_guest_buvid(raw_ck).await;
        let cookie = build_cookie_header(raw_ck, guest.as_ref());
        let body = self.get_text(&url, &cookie).await?;
        parse_search_json(&body)
    }
}

pub struct BilibiliSite;

impl BilibiliSite {
    /// Normalizes a Bilibili `get_info` JSON payload into a platform-agnostic `RoomSnapshot`.
    pub fn parse_room_info_json(json_str: &str) -> PrismResult<RoomSnapshot> {
        let root: Value = serde_json::from_str(json_str).map_err(|e| PrismError::Parse {
            platform: "bilibili".to_string(),
            message: format!("invalid json: {e}"),
        })?;

        let data = root.get("data").ok_or_else(|| PrismError::Parse {
            platform: "bilibili".to_string(),
            message: "missing `data` object".to_string(),
        })?;

        let room_id = data
            .get("room_id")
            .and_then(Value::as_i64)
            .map(|n| n.to_string())
            .ok_or_else(|| PrismError::Parse {
                platform: "bilibili".to_string(),
                message: "missing `room_id`".to_string(),
            })?;

        let title = data
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let creator_name = data
            .get("uname")
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();
        let cover_url = data
            .get("user_cover")
            .or_else(|| data.get("keyframe"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let is_live = data.get("live_status").and_then(Value::as_i64) == Some(1);

        let area = data.get("area_name").and_then(Value::as_str).unwrap_or("");
        let parent = data
            .get("parent_area_name")
            .and_then(Value::as_str)
            .unwrap_or("");
        let combined_cat = format!("{parent} {area}");
        let domain = DomainClassifier::classify(&combined_cat, &[]);

        let is_portrait = data.get("is_portrait").and_then(Value::as_bool) == Some(true);
        let aspect = if is_portrait {
            AspectProfile::Portrait9x16
        } else {
            AspectProfile::Auto
        };

        let mut metadata = BTreeMap::new();
        if !parent.is_empty() {
            metadata.insert("parent_area".to_string(), parent.to_string());
        }
        if !area.is_empty() {
            metadata.insert("area".to_string(), area.to_string());
        }

        Ok(RoomSnapshot {
            platform_id: "bilibili".to_string(),
            room_id,
            title,
            creator_name,
            cover_url,
            is_live,
            domain,
            aspect,
            language: Some("zh".to_string()),
            content_rating: ContentRating::General,
            tags: [parent, area]
                .into_iter()
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect(),
            metadata,
        })
    }
}

impl LiveSite for BilibiliSite {
    fn platform_id(&self) -> &'static str {
        "bilibili"
    }

    fn display_name(&self) -> &'static str {
        "哔哩哔哩"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "live.bilibili.com" && !host.ends_with(".live.bilibili.com") {
            return None;
        }
        let seg = parsed.path_segments()?.find(|s| !s.is_empty())?;
        let digits: String = seg.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            None
        } else {
            Some(digits)
        }
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim();
        if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "bilibili".to_string(),
            message: format!("invalid bilibili room id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core_types::ContentDomain;

    #[test]
    fn parses_bilibili_music_portrait_room_snapshot() {
        let fixture = r#"{
            "code": 0,
            "data": {
                "room_id": 21452505,
                "title": "深夜不插电吉他弹唱",
                "uname": "民谣小馆",
                "live_status": 1,
                "parent_area_name": "娱乐",
                "area_name": "唱见电台",
                "is_portrait": true,
                "user_cover": "https://i0.hdslb.com/cover.jpg"
            }
        }"#;

        let snap = BilibiliSite::parse_room_info_json(fixture).unwrap();
        assert_eq!(snap.room_id, "21452505");
        assert!(snap.is_live);
        assert_eq!(snap.domain, ContentDomain::MusicPerformance);
        assert_eq!(snap.aspect, AspectProfile::Portrait9x16);
    }

    #[test]
    fn wbi_signing_and_play_info_ordering_work() {
        let img = "7cd084941338484aae1ad9425b84077c";
        let sub = "4932caff0ff746eab6f01bf08b70ac45";
        let mixin = wbi_mixin_key(img, sub).unwrap();
        assert_eq!(mixin.len(), 32);
        let q = wbi_sign_query(
            &[("room_id", "21452505"), ("note", "a!'()*b")],
            img,
            sub,
            1700000000,
        )
        .unwrap();
        assert!(q.contains("note=ab"));
        assert!(q.contains("w_rid="));
        assert!(q.starts_with("note=ab&room_id=21452505&wts=1700000000&w_rid="));

        let play_json = r#"{
            "code": 0,
            "data": {
                "playurl_info": {
                    "playurl": {
                        "g_qn_desc": [{"qn": 10000, "desc": "原画"}, {"qn": 400, "desc": "蓝光"}],
                        "stream": [
                            {
                                "protocol_name": "http_hls",
                                "format": [{
                                    "format_name": "ts",
                                    "codec": [{
                                        "codec_name": "avc",
                                        "current_qn": 10000,
                                        "accept_qn": [10000, 400],
                                        "base_url": "/live-bvc/123.m3u8",
                                        "url_info": [{"host": "https://cn-hls.bilivideo.com", "extra": "?expires=1800000000"}]
                                    }]
                                }]
                            },
                            {
                                "protocol_name": "http_stream",
                                "format": [{
                                    "format_name": "flv",
                                    "codec": [{
                                        "codec_name": "avc",
                                        "current_qn": 10000,
                                        "accept_qn": [10000, 400],
                                        "base_url": "/live-bvc/123.flv",
                                        "url_info": [
                                            {"host": "https://mcdn.bilivideo.com", "extra": "?expires=1800000000"},
                                            {"host": "https://cn-gotcha.bilivideo.com", "extra": "?expires=1800000000"}
                                        ]
                                    }]
                                }]
                            }
                        ]
                    }
                }
            }
        }"#;
        let res = parse_play_info_json(play_json, 10000, "21452505", "").unwrap();
        assert_eq!(res.qualities.len(), 2);
        assert_eq!(res.lines[0].format, StreamFormat::Flv);
        assert!(res.lines[0].url.contains("cn-gotcha.bilivideo.com"));
        assert_eq!(res.lines[0].expires_at_ms, Some(1_800_000_000_000));
    }

    #[test]
    fn parses_danmaku_info_putting_general_gateway_first() {
        let json = r#"{
            "code": 0,
            "data": {
                "token": "dm_tok_123",
                "host_list": [
                    {"host": "broadcastlv.chat.bilibili.com", "wss_port": 443},
                    {"host": "tx-gz-live-comet.chat.bilibili.com", "wss_port": 2245}
                ]
            }
        }"#;
        let ep = parse_danmaku_info_json(json, "21452505", 42, "buv3", "DedeUserID=42").unwrap();
        assert_eq!(ep.urls[0], BILIBILI_DANMAKU_GATEWAY);
        assert_eq!(ep.urls.len(), 2);
        assert_eq!(
            ep.urls[1],
            "wss://tx-gz-live-comet.chat.bilibili.com:2245/sub"
        );
        assert_eq!(ep.token, "dm_tok_123");
    }

    #[test]
    fn search_strips_em_tags_from_title_area_and_parent() {
        let json = r#"{
            "code": 0,
            "data": {
                "page": 1,
                "numPages": 1,
                "result": {
                    "live_room": [{
                        "roomid": 123456,
                        "title": "<em class=\"keyword\">英雄联盟</em>排位赛",
                        "uname": "测试主播",
                        "cate_name": "<em class=\"keyword\">英雄联盟</em>",
                        "parent_name": "<em class=\"keyword\">网游</em>",
                        "live_status": 1
                    }]
                }
            }
        }"#;
        let page = parse_search_json(json).unwrap();
        assert_eq!(page.rooms.len(), 1);
        assert_eq!(page.rooms[0].title, "英雄联盟排位赛");
        assert_eq!(page.rooms[0].tags, vec!["网游", "英雄联盟"]);
        assert!(
            format!("{:?}", page.rooms[0].domain).contains("英雄联盟")
                || !format!("{:?}", page.rooms[0].domain).contains("<em")
        );
    }
}
