//! LiveMe adapter: featured list (`lvapi.liveme.com/live/featurelist`),
//! keyword search, `uid_vid_by_short_id`, `user/getinfo`, and signed `live/queryinfosimple`
//! (`lm-s-sign` MD5 request envelope).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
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

pub const LIVEME_ORIGIN: &str = "https://www.liveme.com";
pub const LIVEME_API_HOST: &str = "https://live.liveme.com";
pub const LIVEME_DIRECTORY_HOST: &str = "https://lvapi.liveme.com";
pub const LIVEME_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
const LM_CLIENT_ID: &str = "LM6000101139961122666757";
const LM_SECRET: &str = "dd46dbb442b6e4ba817d6347d2ddf493";
const VALI_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTWXYZabcdefhijkmnprstwxyz2345678";
const DEFAULT_TITLES: &[&str] = &[
    "Click for fun!",
    "¡Haz clic para divertirte!",
    "Clique e divirta-se!",
    "Нажмите и веселитесь!",
    "انقر للمتعة!",
];

static SIGN_COUNTER: AtomicU64 = AtomicU64::new(0);

fn is_short_id(raw: &str) -> bool {
    (5..=12).contains(&raw.len())
        && !raw.starts_with('0')
        && raw.bytes().all(|b| b.is_ascii_digit())
}

fn is_long_id(raw: &str) -> bool {
    (13..=24).contains(&raw.len())
        && !raw.starts_with('0')
        && raw.bytes().all(|b| b.is_ascii_digit())
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn gen_vali() -> String {
    let mut seed = now_ms() as u64
        ^ SIGN_COUNTER
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_mul(31);
    let mut next_ch = || -> char {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let idx = (seed as usize) % VALI_ALPHABET.len();
        VALI_ALPHABET.get(idx).copied().unwrap_or(b'A') as char
    };
    let mut out = String::with_capacity(15);
    for _ in 0..4 {
        out.push(next_ch());
    }
    out.push('l');
    for _ in 0..4 {
        out.push(next_ch());
    }
    out.push('m');
    for _ in 0..5 {
        out.push(next_ch());
    }
    out
}

/// Computes LiveMe's `lm_s_*` form fields and `lm-s-sign` MD5 signature.
pub fn sign_request(
    query: &[(&str, &str)],
    form: &[(&str, String)],
    timestamp: &str,
) -> (Vec<(String, String)>, String) {
    let mut fields: Vec<(String, String)> = form
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect();
    fields.push(("lm_s_id".to_string(), LM_CLIENT_ID.to_string()));
    fields.push(("lm_s_ts".to_string(), timestamp.to_string()));
    fields.push(("lm_s_str".to_string(), md5_hex(timestamp.as_bytes())));
    fields.push(("lm_s_ver".to_string(), "1".to_string()));
    fields.push(("h5".to_string(), "1".to_string()));

    let mut all: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in query {
        all.insert((*k).to_string(), (*v).to_string());
    }
    for (k, v) in &fields {
        all.insert(k.clone(), v.clone());
    }

    let mut material = String::new();
    for (k, v) in all {
        material.push_str(&k);
        material.push_str(&v);
    }
    material.push_str(LM_CLIENT_ID);
    material.push_str(timestamp);
    material.push_str(LM_SECRET);
    let sig = md5_hex(material.as_bytes());
    (fields, sig)
}

fn headers(short_id: Option<&str>) -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), LIVEME_UA.to_string());
    h.insert(
        "accept".to_string(),
        "application/json, text/plain, */*".to_string(),
    );
    h.insert("accept-language".to_string(), "en-US,en;q=0.9".to_string());
    h.insert("origin".to_string(), LIVEME_ORIGIN.to_string());
    h.insert(
        "referer".to_string(),
        match short_id {
            Some(id) => format!("{LIVEME_ORIGIN}/livehot/streaming/{id}"),
            None => format!("{LIVEME_ORIGIN}/livehot"),
        },
    );
    h
}

fn media_headers(short_id: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), LIVEME_UA.to_string());
    h.insert("origin".to_string(), LIVEME_ORIGIN.to_string());
    h.insert(
        "referer".to_string(),
        format!("{LIVEME_ORIGIN}/livehot/streaming/{short_id}"),
    );
    h
}

fn check_http_status(status: u16, what: &str) -> PrismResult<()> {
    match status {
        200 => Ok(()),
        400 => Err(PrismError::Parse {
            platform: "liveme".to_string(),
            message: format!("{what}: HTTP 400"),
        }),
        401 | 403 => Err(PrismError::SecurityPolicy(format!(
            "liveme {what}: HTTP {status}"
        ))),
        404 => Err(PrismError::NotFound(format!("liveme {what}: HTTP 404"))),
        420 | 429 => Err(PrismError::RateLimited(format!(
            "liveme {what}: HTTP {status}"
        ))),
        other => Err(PrismError::Network(format!("liveme {what}: HTTP {other}"))),
    }
}

fn parse_envelope(body: &str, what: &str) -> PrismResult<Value> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "liveme".to_string(),
        message: format!("{what}: invalid JSON: {e}"),
    })?;
    let code = root
        .get("status")
        .and_then(json_i64)
        .ok_or_else(|| PrismError::Parse {
            platform: "liveme".to_string(),
            message: format!("{what}: missing status"),
        })?;
    let msg = root.get("msg").and_then(Value::as_str).unwrap_or("");
    match code {
        200 => Ok(root),
        400 | 404 => Err(PrismError::NotFound(format!("liveme {what}: {code} {msg}"))),
        401 | 403 => Err(PrismError::SecurityPolicy(format!(
            "liveme {what}: {code} {msg}"
        ))),
        420 | 429 => Err(PrismError::RateLimited(format!(
            "liveme {what}: {code} {msg}"
        ))),
        500 if msg.contains("not exist") => {
            Err(PrismError::NotFound(format!("liveme {what}: {msg}")))
        }
        other if other >= 500 => Err(PrismError::Network(format!("liveme {what}: {other} {msg}"))),
        other => Err(PrismError::Parse {
            platform: "liveme".to_string(),
            message: format!("{what}: status {other} {msg}"),
        }),
    }
}

fn is_under(host: &str, root: &str) -> bool {
    host == root || host.ends_with(&format!(".{root}"))
}

fn normalize_image(val: Option<&Value>) -> Option<String> {
    let raw = val.and_then(Value::as_str)?.trim();
    if raw.is_empty() || raw.len() > 8192 {
        return None;
    }
    let abs = if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        raw.to_string()
    };
    let mut uri = Url::parse(&abs).ok()?;
    let host = uri.host_str()?.to_ascii_lowercase();
    if !matches!(uri.scheme(), "http" | "https")
        || !uri.username().is_empty()
        || uri.password().is_some()
        || uri.fragment().is_some()
        || !(is_under(&host, "esxscloud.com")
            || is_under(&host, "liveme.com")
            || is_under(&host, "linkv.fun"))
    {
        return None;
    }
    let _ = uri.set_scheme("https");
    Some(uri.to_string())
}

fn normalize_media_url(raw: &str, is_hls: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 65536
        || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f)
    {
        return None;
    }
    let mut uri = Url::parse(trimmed).ok()?;
    let ext = if is_hls { ".m3u8" } else { ".flv" };
    if !matches!(uri.scheme(), "http" | "https")
        || !uri.username().is_empty()
        || uri.password().is_some()
        || uri.fragment().is_some()
        || !uri.path().to_ascii_lowercase().ends_with(ext)
    {
        return None;
    }
    let host = uri.host_str()?.to_ascii_lowercase();
    if uri.port().is_none()
        && (is_under(&host, "linkv.fun")
            || is_under(&host, "emolm.com")
            || is_under(&host, "liveme.com"))
    {
        let _ = uri.set_scheme("https");
        Some(uri.to_string())
    } else {
        Some(trimmed.to_string())
    }
}

fn flatten_urls(val: Option<&Value>, depth: usize, out: &mut Vec<String>) {
    if depth > 3 {
        return;
    }
    let Some(v) = val else {
        return;
    };
    match v {
        Value::String(s) => {
            let t = s.trim();
            if t.starts_with("http://") || t.starts_with("https://") {
                out.push(t.to_string());
            } else if t.len() <= 131_072 && (t.starts_with('[') || t.starts_with('{')) {
                if let Ok(parsed) = serde_json::from_str::<Value>(t) {
                    flatten_urls(Some(&parsed), depth + 1, out);
                }
            }
        }
        Value::Array(arr) if arr.len() <= 32 => {
            for item in arr {
                flatten_urls(Some(item), depth + 1, out);
            }
        }
        Value::Object(map) if map.len() <= 32 => {
            for item in map.values() {
                flatten_urls(Some(item), depth + 1, out);
            }
        }
        _ => {}
    }
}

fn restriction_of(video: &Value) -> Option<&'static str> {
    if video.get("ispvt").and_then(json_i64) == Some(1) {
        return Some("private");
    }
    if video.get("livebptype").and_then(json_i64) == Some(7) {
        return Some("paid");
    }
    if let Some(label) = video.get("hot_label_v2") {
        let parsed = if let Some(s) = label.as_str() {
            serde_json::from_str::<Value>(s.trim()).ok()
        } else {
            Some(label.clone())
        };
        if let Some(text) = parsed
            .as_ref()
            .and_then(|v| v.get("text"))
            .and_then(Value::as_str)
        {
            if text.trim().eq_ignore_ascii_case("paid broadcast") {
                return Some("paid");
            }
        }
    }
    None
}

fn parse_video_snapshot(video: &Value, user: Option<&Value>) -> Option<RoomSnapshot> {
    let short_id = video
        .get("ushortid")
        .or_else(|| user.and_then(|u| u.get("short_id")))
        .and_then(|v| {
            v.as_str()
                .map(ToString::to_string)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })?;
    if !is_short_id(&short_id) {
        return None;
    }
    let nick = video
        .get("uname")
        .or_else(|| user.and_then(|u| u.get("uname")))
        .or_else(|| user.and_then(|u| u.get("nickname")))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let raw_title = video
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let title = if raw_title.is_empty() || DEFAULT_TITLES.contains(&raw_title) {
        nick.clone()
    } else {
        raw_title.to_string()
    };
    let online = video.get("online").and_then(json_i64);
    let status = video.get("status").and_then(json_i64);
    let room_state = video.get("roomstate").and_then(json_i64);
    let is_live = online == Some(1) && status == Some(0) && room_state == Some(0);
    let mut metadata = BTreeMap::new();
    if let Some(uid) = video
        .get("userid")
        .or_else(|| user.and_then(|u| u.get("userid")))
        .and_then(|v| {
            v.as_str()
                .map(ToString::to_string)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })
    {
        metadata.insert("user_id".to_string(), uid);
    }
    if let Some(vid) = video
        .get("vid")
        .or_else(|| video.get("vdoid"))
        .and_then(|v| {
            v.as_str()
                .map(ToString::to_string)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })
    {
        if !vid.is_empty() {
            metadata.insert("video_id".to_string(), vid);
        }
    }
    if is_live {
        if let Some(r) = restriction_of(video) {
            metadata.insert("restriction".to_string(), r.to_string());
        }
        if let Some(p) = video.get("playnumber").and_then(json_i64) {
            metadata.insert("online_viewers".to_string(), p.to_string());
        }
        if let Some(h) = video.get("heat").and_then(json_i64) {
            metadata.insert("heat".to_string(), h.to_string());
        }
    }
    let cover = normalize_image(video.get("videocapture"))
        .or_else(|| normalize_image(video.get("smallcover")));
    let country = video
        .get("countryCode")
        .or_else(|| video.get("country_code"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_uppercase();
    Some(RoomSnapshot {
        platform_id: "liveme".to_string(),
        room_id: short_id,
        title: title.clone(),
        creator_name: nick,
        cover_url: cover,
        is_live,
        domain: DomainClassifier::classify("LiveMe", &[title]),
        aspect: AspectProfile::Portrait9x16,
        language: if country.len() == 2 {
            Some(country)
        } else {
            None
        },
        content_rating: ContentRating::General,
        tags: vec!["LiveMe".to_string()],
        metadata,
    })
}

fn parse_streams(video: &Value, short_id: &str) -> (Vec<PlayQuality>, Vec<PlayLine>) {
    let hdrs = media_headers(short_id);
    let mut qualities = Vec::new();
    let mut lines = Vec::new();
    let mut seen = HashSet::new();

    for (qid, label, sort, flv_fields, hls_fields) in [
        (
            "source",
            "原画",
            300,
            vec!["videosource", "videosourcemore"],
            vec!["hlsvideosource"],
        ),
        (
            "smooth",
            "流畅",
            200,
            vec!["smallsource", "smallsourcemore"],
            vec![],
        ),
    ] {
        let mut added_any = false;
        let mut flv_idx = 0usize;
        for f in flv_fields {
            let mut raw_urls = Vec::new();
            flatten_urls(video.get(f), 0, &mut raw_urls);
            for raw in raw_urls {
                if let Some(url) = normalize_media_url(&raw, false) {
                    if seen.insert(url.clone()) {
                        flv_idx += 1;
                        added_any = true;
                        lines.push(PlayLine {
                            line_id: if flv_idx == 1 {
                                format!("{qid}:flv")
                            } else {
                                format!("{qid}:flv#{flv_idx}")
                            },
                            url,
                            format: StreamFormat::Flv,
                            codec: None,
                            headers: hdrs.clone(),
                            expires_at_ms: None,
                        });
                    }
                }
            }
        }
        let mut hls_idx = 0usize;
        for f in hls_fields {
            let mut raw_urls = Vec::new();
            flatten_urls(video.get(f), 0, &mut raw_urls);
            for raw in raw_urls {
                if let Some(url) = normalize_media_url(&raw, true) {
                    if seen.insert(url.clone()) {
                        hls_idx += 1;
                        added_any = true;
                        lines.push(PlayLine {
                            line_id: if hls_idx == 1 {
                                format!("{qid}:hls")
                            } else {
                                format!("{qid}:hls#{hls_idx}")
                            },
                            url,
                            format: StreamFormat::Hls,
                            codec: None,
                            headers: hdrs.clone(),
                            expires_at_ms: None,
                        });
                    }
                }
            }
        }
        if added_any {
            qualities.push(PlayQuality {
                id: qid.to_string(),
                label: label.to_string(),
                sort_order: sort,
                codec: None,
            });
        }
    }
    (qualities, lines)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveMeLink {
    ShortId(String),
    UserId(String),
    VideoId(String),
}

impl LiveMeLink {
    pub fn parse(raw: &str) -> Option<Self> {
        let uri = crate::sites::extract_first_url(raw)?;
        if !matches!(uri.scheme(), "http" | "https")
            || !uri.username().is_empty()
            || uri.password().is_some()
        {
            return None;
        }
        let host = uri.host_str()?.to_ascii_lowercase();
        if host != "liveme.com" && host != "www.liveme.com" {
            return None;
        }
        let segs: Vec<&str> = uri.path_segments()?.filter(|s| !s.is_empty()).collect();
        if segs.is_empty() || segs.iter().any(|s| *s == "." || *s == "..") {
            return None;
        }
        let has_locale = segs
            .first()
            .is_some_and(|s| (2..=5).contains(&s.len()) && (s.len() == 2 || s.contains('-')));
        let tail = if has_locale && segs.len() > 1 {
            &segs[1..]
        } else {
            &segs[..]
        };
        let lower: Vec<String> = tail.iter().map(|s| s.to_ascii_lowercase()).collect();
        match lower.as_slice() {
            [a, b, _] if a == "livehot" && b == "streaming" && is_short_id(tail[2]) => {
                Some(Self::ShortId(tail[2].to_string()))
            }
            [a, _] if a == "u" && is_long_id(tail[1]) => Some(Self::UserId(tail[1].to_string())),
            [a, _] if a == "v" && is_long_id(tail[1]) => Some(Self::VideoId(tail[1].to_string())),
            [a, b, _, d] if a == "m" && b == "v" && d == "index.html" && is_long_id(tail[2]) => {
                Some(Self::VideoId(tail[2].to_string()))
            }
            _ => None,
        }
    }
}

pub struct LiveMeSite;

impl LiveSite for LiveMeSite {
    fn platform_id(&self) -> &'static str {
        "liveme"
    }

    fn display_name(&self) -> &'static str {
        "LiveMe"
    }

    fn try_parse_url(&self, raw_url: &str) -> Option<String> {
        match LiveMeLink::parse(raw_url)? {
            LiveMeLink::ShortId(id) => Some(id),
            LiveMeLink::UserId(_) | LiveMeLink::VideoId(_) => None,
        }
    }

    fn parse_room_id(&self, raw: &str) -> PrismResult<String> {
        let trimmed = raw.trim();
        if is_short_id(trimmed) {
            return Ok(trimmed.to_string());
        }
        if let Some(id) = self.try_parse_url(trimmed) {
            return Ok(id);
        }
        Err(PrismError::InvalidArgument(format!(
            "invalid liveme short id `{trimmed}`"
        )))
    }
}

pub struct LiveMeAdapter {
    http: Arc<StealthTlsClient>,
    api_host: String,
    directory_host: String,
}

impl LiveMeAdapter {
    pub fn new(http: Arc<StealthTlsClient>) -> Self {
        Self {
            http,
            api_host: LIVEME_API_HOST.to_string(),
            directory_host: LIVEME_DIRECTORY_HOST.to_string(),
        }
    }

    pub fn with_base_urls(
        http: Arc<StealthTlsClient>,
        api_host: impl Into<String>,
        directory_host: impl Into<String>,
    ) -> Self {
        Self {
            http,
            api_host: api_host.into().trim_end_matches('/').to_string(),
            directory_host: directory_host.into().trim_end_matches('/').to_string(),
        }
    }

    async fn get_json(&self, url: &str, short_id: Option<&str>, what: &str) -> PrismResult<Value> {
        let resp = self
            .http
            .send_request_full(
                Method::GET,
                url,
                &headers(short_id),
                None,
                "liveme",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        check_http_status(resp.status, what)?;
        let body = String::from_utf8_lossy(&resp.body);
        parse_envelope(&body, what)
    }

    async fn fetch_mapping(&self, short_id: &str) -> PrismResult<(String, String)> {
        let url = format!(
            "{}/liveme_ent/v1/user/uid_vid_by_short_id?alias=liveme&tongdun_black_box=1&os=web&_time={}&h5=1&thirdchannel=6&short_id={short_id}",
            self.api_host,
            now_ms()
        );
        let root = self
            .get_json(&url, Some(short_id), "uid_vid_by_short_id")
            .await?;
        let data = root.get("data").ok_or_else(|| PrismError::Parse {
            platform: "liveme".to_string(),
            message: "uid_vid_by_short_id: missing data".to_string(),
        })?;
        let uid = data
            .get("uid")
            .and_then(|v| {
                v.as_str()
                    .map(ToString::to_string)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .filter(|s| is_long_id(s))
            .ok_or_else(|| PrismError::Parse {
                platform: "liveme".to_string(),
                message: "uid_vid_by_short_id: invalid uid".to_string(),
            })?;
        let vid = data
            .get("vid")
            .and_then(|v| {
                v.as_str()
                    .map(ToString::to_string)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .unwrap_or_default();
        Ok((uid, vid))
    }

    async fn fetch_profile(&self, user_id: &str) -> PrismResult<RoomSnapshot> {
        let url = format!(
            "{}/user/getinfo?alias=liveme&tongdun_black_box=1&os=web&_time={}&h5=1&thirdchannel=6&userid={user_id}",
            self.api_host,
            now_ms()
        );
        let root = self.get_json(&url, None, "getinfo").await?;
        let info = root
            .get("data")
            .and_then(|d| d.get("user"))
            .and_then(|u| u.get("user_info"))
            .ok_or_else(|| PrismError::Parse {
                platform: "liveme".to_string(),
                message: "getinfo: missing user_info".to_string(),
            })?;
        let short_id = info
            .get("short_id")
            .and_then(|v| {
                v.as_str()
                    .map(ToString::to_string)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .filter(|s| is_short_id(s))
            .ok_or_else(|| PrismError::Parse {
                platform: "liveme".to_string(),
                message: "getinfo: invalid short_id".to_string(),
            })?;
        let nick = info
            .get("nickname")
            .or_else(|| info.get("uname"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let mut metadata = BTreeMap::new();
        metadata.insert("user_id".to_string(), user_id.to_string());
        Ok(RoomSnapshot {
            platform_id: "liveme".to_string(),
            room_id: short_id,
            title: nick.clone(),
            creator_name: nick,
            cover_url: normalize_image(info.get("big_cover"))
                .or_else(|| normalize_image(info.get("cover"))),
            is_live: false,
            domain: DomainClassifier::classify("LiveMe", &[]),
            aspect: AspectProfile::Portrait9x16,
            language: info
                .get("countryCode")
                .and_then(Value::as_str)
                .map(|s| s.to_ascii_uppercase())
                .filter(|s| s.len() == 2),
            content_rating: ContentRating::General,
            tags: vec!["LiveMe".to_string()],
            metadata,
        })
    }

    async fn fetch_video(&self, video_id: &str, short_id: Option<&str>) -> PrismResult<Value> {
        let ms = now_ms();
        let seq = SIGN_COUNTER.fetch_add(1, Ordering::Relaxed) % 10;
        let ts = format!("{ms}{seq}");
        let query = [
            ("alias", "liveme"),
            ("tongdun_black_box", "1"),
            ("os", "web"),
        ];
        let form = [
            ("_time", ms.to_string()),
            ("thirdchannel", "6".to_string()),
            ("videoid", video_id.to_string()),
            ("area", "en".to_string()),
            ("vali", gen_vali()),
        ];
        let (fields, sig) = sign_request(&query, &form, &ts);
        let form_body = fields
            .iter()
            .map(|(k, v)| {
                format!(
                    "{}={}",
                    percent_encode_component(k),
                    percent_encode_component(v)
                )
            })
            .collect::<Vec<_>>()
            .join("&");
        let url = format!(
            "{}/live/queryinfosimple?alias=liveme&tongdun_black_box=1&os=web",
            self.api_host
        );
        let mut h = headers(short_id);
        h.insert("lm-s-sign".to_string(), sig);
        h.insert(
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        );
        let resp = self
            .http
            .send_request_full(
                Method::POST,
                &url,
                &h,
                Some(Bytes::from(form_body)),
                "liveme",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        check_http_status(resp.status, "queryinfosimple")?;
        let body = String::from_utf8_lossy(&resp.body);
        parse_envelope(&body, "queryinfosimple")
    }

    pub async fn fetch_popular(&self, page: u32, page_size: u32) -> PrismResult<LiveRoomPage> {
        let p = page.max(1);
        let ps = page_size.clamp(1, 50);
        let url = format!(
            "{}/live/featurelist?countryCode=GLOBAL&page_index={p}&page_size={ps}&pid=3&posid=3002&h5=1",
            self.directory_host
        );
        let root = self.get_json(&url, None, "featurelist").await?;
        let data = root.get("data").ok_or_else(|| PrismError::Parse {
            platform: "liveme".to_string(),
            message: "featurelist: missing data".to_string(),
        })?;
        let rows = data
            .get("video_info")
            .and_then(Value::as_array)
            .ok_or_else(|| PrismError::Parse {
                platform: "liveme".to_string(),
                message: "featurelist: missing video_info".to_string(),
            })?;
        let mut seen = HashSet::new();
        let mut rooms = Vec::new();
        for row in rows {
            if let Some(card) = parse_video_snapshot(row, None) {
                if seen.insert(card.room_id.clone()) {
                    rooms.push(card);
                }
            }
        }
        Ok(LiveRoomPage {
            rooms,
            has_more: data.get("next_page").and_then(json_i64) == Some(1),
        })
    }

    pub async fn search_rooms(&self, keyword: &str, page: u32) -> PrismResult<LiveRoomPage> {
        let q = keyword.trim();
        if q.is_empty() || page < 1 {
            return Ok(LiveRoomPage {
                rooms: Vec::new(),
                has_more: false,
            });
        }
        if is_short_id(q) {
            if page != 1 {
                return Ok(LiveRoomPage {
                    rooms: Vec::new(),
                    has_more: false,
                });
            }
            return match self.fetch_room_detail(q, None).await {
                Ok(r) => Ok(LiveRoomPage {
                    rooms: vec![r],
                    has_more: false,
                }),
                Err(PrismError::NotFound(_)) => Ok(LiveRoomPage {
                    rooms: Vec::new(),
                    has_more: false,
                }),
                Err(e) => Err(e),
            };
        }
        if let Some(link) = LiveMeLink::parse(q) {
            if page != 1 {
                return Ok(LiveRoomPage {
                    rooms: Vec::new(),
                    has_more: false,
                });
            }
            let short_id = match link {
                LiveMeLink::ShortId(id) => id,
                LiveMeLink::UserId(uid) => self.fetch_profile(&uid).await?.room_id,
                LiveMeLink::VideoId(vid) => {
                    let root = self.fetch_video(&vid, None).await?;
                    let vinfo = root
                        .get("data")
                        .and_then(|d| d.get("video_info"))
                        .ok_or_else(|| PrismError::Parse {
                            platform: "liveme".to_string(),
                            message: "queryinfosimple: missing video_info".to_string(),
                        })?;
                    parse_video_snapshot(vinfo, root.get("data").and_then(|d| d.get("user_info")))
                        .ok_or_else(|| PrismError::NotFound("liveme video not found".to_string()))?
                        .room_id
                }
            };
            return Ok(LiveRoomPage {
                rooms: vec![self.fetch_room_detail(&short_id, None).await?],
                has_more: false,
            });
        }
        let url = format!(
            "{}/search/searchKeyword?alias=liveme&tongdun_black_box=1&os=web&_time={}&h5=1&thirdchannel=6&type=1&page={page}&pageSize=20&keyword={}&tuid=&uid=&token=&androidid=",
            self.api_host,
            now_ms(),
            percent_encode_component(q)
        );
        let root = self.get_json(&url, None, "searchKeyword").await?;
        let rows = root
            .get("data")
            .and_then(|d| d.get("data_info"))
            .and_then(Value::as_array)
            .ok_or_else(|| PrismError::Parse {
                platform: "liveme".to_string(),
                message: "searchKeyword: missing data_info".to_string(),
            })?;
        let mut seen = HashSet::new();
        let mut rooms = Vec::new();
        for row in rows {
            let Some(short_id) = row
                .get("short_id")
                .and_then(|v| {
                    v.as_str()
                        .map(ToString::to_string)
                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                })
                .filter(|s| is_short_id(s))
            else {
                continue;
            };
            if !seen.insert(short_id.clone()) {
                continue;
            }
            let nick = row
                .get("nickname")
                .or_else(|| row.get("uname"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            rooms.push(RoomSnapshot {
                platform_id: "liveme".to_string(),
                room_id: short_id,
                title: nick.clone(),
                creator_name: nick,
                cover_url: normalize_image(row.get("face")),
                is_live: row.get("is_live").and_then(json_i64) == Some(1),
                domain: DomainClassifier::classify("LiveMe", &[]),
                aspect: AspectProfile::Portrait9x16,
                language: None,
                content_rating: ContentRating::General,
                tags: vec!["LiveMe".to_string()],
                metadata: BTreeMap::new(),
            });
        }
        Ok(LiveRoomPage {
            has_more: rooms.len() >= 20,
            rooms,
        })
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let short_id = LiveMeSite.parse_room_id(room_id)?;
        let (uid, vid) = self.fetch_mapping(&short_id).await?;
        let mut profile = self.fetch_profile(&uid).await?;
        if vid.is_empty() {
            return Ok(profile);
        }
        let root = self.fetch_video(&vid, Some(&short_id)).await?;
        let data = root.get("data").ok_or_else(|| PrismError::Parse {
            platform: "liveme".to_string(),
            message: "queryinfosimple: missing data".to_string(),
        })?;
        let vinfo = data.get("video_info").ok_or_else(|| PrismError::Parse {
            platform: "liveme".to_string(),
            message: "queryinfosimple: missing video_info".to_string(),
        })?;
        let mut snap = parse_video_snapshot(vinfo, data.get("user_info")).ok_or_else(|| {
            PrismError::Parse {
                platform: "liveme".to_string(),
                message: "queryinfosimple: invalid video snapshot".to_string(),
            }
        })?;
        if snap.cover_url.is_none() {
            snap.cover_url = profile.cover_url.take();
        }
        if snap.language.is_none() {
            snap.language = profile.language.take();
        }
        Ok(snap)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let short_id = LiveMeSite.parse_room_id(room_id)?;
        let (_uid, vid) = self.fetch_mapping(&short_id).await?;
        if vid.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "liveme {short_id}: offline"
            )));
        }
        let root = self.fetch_video(&vid, Some(&short_id)).await?;
        let vinfo = root
            .get("data")
            .and_then(|d| d.get("video_info"))
            .ok_or_else(|| PrismError::Parse {
                platform: "liveme".to_string(),
                message: "queryinfosimple: missing video_info".to_string(),
            })?;
        if let Some(r) = restriction_of(vinfo) {
            return Err(PrismError::StreamUnavailable(format!(
                "liveme {short_id}: restricted ({r})"
            )));
        }
        let online = vinfo.get("online").and_then(json_i64);
        let status = vinfo.get("status").and_then(json_i64);
        let room_state = vinfo.get("roomstate").and_then(json_i64);
        if !(online == Some(1) && status == Some(0) && room_state == Some(0)) {
            return Err(PrismError::StreamUnavailable(format!(
                "liveme {short_id}: not live"
            )));
        }
        let (qualities, lines) = parse_streams(vinfo, &short_id);
        if lines.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "liveme {short_id}: live without media URLs"
            )));
        }
        let wanted = quality_id
            .and_then(|w| qualities.iter().find(|q| q.id == w).map(|q| q.id.clone()))
            .unwrap_or_else(|| {
                qualities
                    .first()
                    .map(|q| q.id.clone())
                    .unwrap_or_else(|| "source".to_string())
            });
        let filtered_lines: Vec<PlayLine> = lines
            .into_iter()
            .filter(|l| l.line_id.starts_with(&format!("{wanted}:")))
            .collect();
        Ok(PlayResolution {
            platform_id: "liveme".to_string(),
            room_id: short_id,
            applied_quality_id: wanted,
            qualities,
            lines: filtered_lines,
        })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        _room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        Err(PrismError::InvalidArgument(
            "liveme has no danmaku support in v5 baseline".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_liveme_request_and_parses_links() {
        let (fields, sig) = sign_request(
            &[("alias", "liveme"), ("os", "web")],
            &[("videoid", "123456789012345".to_string())],
            "17000000000001",
        );
        assert_eq!(sig.len(), 32);
        assert!(fields
            .iter()
            .any(|(k, v)| k == "lm_s_id" && v == LM_CLIENT_ID));

        assert_eq!(
            LiveMeLink::parse("https://www.liveme.com/us/livehot/streaming/12345678"),
            Some(LiveMeLink::ShortId("12345678".to_string()))
        );
        assert_eq!(
            LiveMeLink::parse("https://www.liveme.com/m/v/123456789012345/index.html"),
            Some(LiveMeLink::VideoId("123456789012345".to_string()))
        );
    }

    #[test]
    fn extracts_streams_and_detects_paid_restriction() {
        let video: Value = serde_json::from_str(
            r#"{
                "ushortid":"12345678",
                "userid":"123456789012345",
                "online":1,"status":0,"roomstate":0,
                "uname":"Alice",
                "title":"Click for fun!",
                "videosource":"http://cdn.linkv.fun/live/a.flv",
                "hlsvideosource":"http://cdn.emolm.com/live/a.m3u8"
            }"#,
        )
        .unwrap();
        let snap = parse_video_snapshot(&video, None).unwrap();
        assert_eq!(snap.title, "Alice");
        assert!(snap.is_live);
        let (qs, ls) = parse_streams(&video, "12345678");
        assert_eq!(qs.len(), 1);
        assert_eq!(ls.len(), 2);
        assert!(ls[0].url.starts_with("https://cdn.linkv.fun/"));

        let paid: Value =
            serde_json::from_str(r#"{"hot_label_v2":"{\"text\":\"Paid broadcast\"}"}"#).unwrap();
        assert_eq!(restriction_of(&paid), Some("paid"));
    }
}
