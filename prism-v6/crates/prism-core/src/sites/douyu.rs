use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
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

pub const DOUYU_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36";
pub const DOUYU_DANMAKU_SERVER: &str = "wss://danmuproxy.douyu.com:8506";
const MAX_HASH_ROUNDS: u32 = 4096;
const DESCRIPTOR_MARGIN_SECS: i64 = 30;
const DESCRIPTOR_LIFETIME_SECS: i64 = 300;

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn json_str_or_num(v: &Value) -> Option<String> {
    v.as_str()
        .map(ToString::to_string)
        .or_else(|| v.as_i64().map(|n| n.to_string()))
        .or_else(|| v.as_u64().map(|n| n.to_string()))
}

fn parse_expire_ms(url: &str) -> Option<i64> {
    let parsed = Url::parse(url).ok()?;
    for (k, v) in parsed.query_pairs() {
        if k == "expire" || k == "wsTime" {
            if let Ok(secs) = v.parse::<i64>() {
                if secs > 0 {
                    return Some(secs.saturating_mul(1000));
                }
            }
        }
    }
    None
}

/// Signing descriptor returned by Douyu `getEncryption`.
#[derive(Debug, Clone)]
pub struct DouyuDescriptor {
    pub key: String,
    pub rand_str: String,
    pub enc_data: String,
    pub enc_time: u32,
    pub expire_at_secs: i64,
    pub is_special: bool,
    fetched_at_secs: i64,
}

impl DouyuDescriptor {
    /// Parses `data` from `getEncryption`, enforcing `1..=4096` hash rounds.
    pub fn from_json(value: &Value, fetched_at_secs: i64) -> Option<Self> {
        let key = value.get("key")?.as_str()?.trim();
        let rand_str = value.get("rand_str")?.as_str()?.trim();
        let enc_data = value.get("enc_data")?.as_str()?.trim();
        let enc_time_i = value.get("enc_time").and_then(json_i64)?;
        let expire_at_secs = value.get("expire_at").and_then(json_i64)?;
        if key.is_empty() || rand_str.is_empty() || enc_data.is_empty() {
            return None;
        }
        let enc_time = u32::try_from(enc_time_i).ok()?;
        if enc_time == 0 || enc_time > MAX_HASH_ROUNDS {
            return None;
        }
        let is_special = value.get("is_special").and_then(json_i64) == Some(1);
        Some(Self {
            key: key.to_string(),
            rand_str: rand_str.to_string(),
            enc_data: enc_data.to_string(),
            enc_time,
            expire_at_secs,
            is_special,
            fetched_at_secs,
        })
    }

    pub fn usable_at(&self, now_s: i64) -> bool {
        self.expire_at_secs > now_s.saturating_add(DESCRIPTOR_MARGIN_SECS)
            && now_s.saturating_sub(self.fetched_at_secs) < DESCRIPTOR_LIFETIME_SECS
    }

    /// Computes Douyu `auth` hash for `room_id` at Unix second `tt`.
    pub fn auth(&self, room_id: &str, tt: i64) -> String {
        let mut secret = self.rand_str.clone();
        for _ in 0..self.enc_time {
            secret = md5_hex(format!("{secret}{}", self.key).as_bytes());
        }
        if self.is_special {
            md5_hex(format!("{secret}{}", self.key).as_bytes())
        } else {
            md5_hex(format!("{secret}{}{room_id}{tt}", self.key).as_bytes())
        }
    }
}

fn api_headers(cookie: &str) -> HashMap<String, String> {
    let mut headers = HashMap::new();
    headers.insert("user-agent".to_string(), DOUYU_USER_AGENT.to_string());
    headers.insert("origin".to_string(), "https://www.douyu.com".to_string());
    headers.insert("referer".to_string(), "https://www.douyu.com/".to_string());
    if !cookie.trim().is_empty() {
        headers.insert("cookie".to_string(), cookie.trim().to_string());
    }
    headers
}

fn media_headers(room_id: &str, cookie: &str) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    headers.insert("user-agent".to_string(), DOUYU_USER_AGENT.to_string());
    headers.insert("origin".to_string(), "https://www.douyu.com".to_string());
    headers.insert(
        "referer".to_string(),
        format!("https://www.douyu.com/{room_id}"),
    );
    if !cookie.trim().is_empty() {
        headers.insert("cookie".to_string(), cookie.trim().to_string());
    }
    headers
}

fn extract_media_url(data: &Value) -> Option<String> {
    let live = data
        .get("rtmp_live")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if live.starts_with("http://") || live.starts_with("https://") {
        return Some(live.to_string());
    }
    for key in ["rtmp_url", "flv_url"] {
        let base = data.get(key).and_then(Value::as_str).unwrap_or("").trim();
        if !base.is_empty() && !live.is_empty() {
            let joined = format!(
                "{}/{}",
                base.trim_end_matches('/'),
                live.trim_start_matches('/')
            );
            if joined.starts_with("http://") || joined.starts_with("https://") {
                return Some(joined);
            }
        }
    }
    for key in ["player_1", "stream_url", "url"] {
        let val = data.get(key).and_then(Value::as_str).unwrap_or("").trim();
        if val.starts_with("http://") || val.starts_with("https://") {
            return Some(val.to_string());
        }
    }
    None
}

fn snippet(body: &str) -> String {
    let trimmed: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.chars().count() <= 120 {
        trimmed
    } else {
        let prefix: String = trimmed.chars().take(120).collect();
        format!("{prefix}...")
    }
}

/// Extracts Douyu CDN codes from a `getH5PlayV1` JSON payload, putting reliable
/// standard CDNs ahead of `scdn*` edge/P2P nodes (matching v5 `DouyuApi.cdns`).
pub fn parse_cdn_codes(body: &str) -> Vec<String> {
    let Ok(root) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let Some(data) = root.get("data") else {
        return Vec::new();
    };
    let mut codes = Vec::new();
    if let Some(arr) = data.get("cdnsWithName").and_then(Value::as_array) {
        for item in arr {
            if let Some(code) = item.get("cdn").and_then(Value::as_str) {
                let trimmed = code.trim();
                if !trimmed.is_empty() && !codes.iter().any(|c| c == trimmed) {
                    codes.push(trimmed.to_string());
                }
            }
        }
    }
    if let Some(current) = data.get("rtmp_cdn").and_then(Value::as_str) {
        let trimmed = current.trim();
        if !trimmed.is_empty() && !codes.iter().any(|c| c == trimmed) {
            codes.insert(0, trimmed.to_string());
        }
    }
    let mut primary = Vec::new();
    let mut scdn = Vec::new();
    for code in codes {
        if code.starts_with("scdn") {
            scdn.push(code);
        } else {
            primary.push(code);
        }
    }
    primary.extend(scdn);
    primary
}

/// Parses a `getH5Play` / `getH5PlayV1` JSON response into `(qualities, lines, applied_rate)`.
pub fn parse_h5_play_json(
    body: &str,
    room_id: &str,
    cdn: &str,
    cookie: &str,
) -> PrismResult<(Vec<PlayQuality>, Vec<PlayLine>, Option<i64>)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "douyu".to_string(),
        message: format!("getH5PlayV1: invalid json: {e} ({})", snippet(body)),
    })?;
    let code = root
        .get("error")
        .or_else(|| root.get("code"))
        .and_then(json_i64)
        .ok_or_else(|| PrismError::Parse {
            platform: "douyu".to_string(),
            message: format!("getH5PlayV1: missing error code ({})", snippet(body)),
        })?;
    if code != 0 {
        let msg = root.get("msg").and_then(Value::as_str).unwrap_or("");
        return Err(PrismError::Parse {
            platform: "douyu".to_string(),
            message: format!("getH5PlayV1: error {code} {msg}")
                .trim()
                .to_string(),
        });
    }
    let data = root.get("data").ok_or_else(|| PrismError::Parse {
        platform: "douyu".to_string(),
        message: "getH5PlayV1: missing data".to_string(),
    })?;

    let mut qualities = Vec::new();
    if let Some(rates) = data.get("multirates").and_then(Value::as_array) {
        let total = rates.len() as i32;
        for (idx, item) in rates.iter().enumerate() {
            let Some(rate) = item.get("rate").and_then(json_i64) else {
                continue;
            };
            let label = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("默认")
                .to_string();
            qualities.push(PlayQuality {
                id: rate.to_string(),
                label,
                sort_order: total - idx as i32,
                codec: Some("avc".to_string()),
            });
        }
    }

    let applied_rate = data.get("rate").and_then(json_i64).filter(|&r| r >= 0);
    let mut lines = Vec::new();
    if let Some(url) = extract_media_url(data) {
        let format = if url.to_ascii_lowercase().contains(".m3u8") {
            StreamFormat::Hls
        } else if url.to_ascii_lowercase().contains(".flv") {
            StreamFormat::Flv
        } else {
            StreamFormat::Other
        };
        let line_id = if !cdn.is_empty() {
            cdn.to_string()
        } else {
            data.get("rtmp_cdn")
                .and_then(Value::as_str)
                .unwrap_or("auto")
                .to_string()
        };
        lines.push(PlayLine {
            line_id,
            expires_at_ms: parse_expire_ms(&url),
            url,
            format,
            codec: Some("avc".to_string()),
            headers: media_headers(room_id, cookie),
        });
    }

    Ok((qualities, lines, applied_rate))
}

fn is_douyu_replay_title(title: &str) -> bool {
    const REPLAY_MARKERS: &[&str] = &[
        "【重播】",
        "[重播]",
        "【录像】",
        "[录像]",
        "【轮播】",
        "[轮播]",
        "重播中",
        "这是录像",
    ];
    REPLAY_MARKERS.iter().any(|m| title.contains(m))
}

/// Parses Douyu `allpage/6/{page}` popular list JSON.
pub fn parse_room_list_json(body: &str, page: u32) -> PrismResult<LiveRoomPage> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "douyu".to_string(),
        message: format!("room list: invalid json: {e}"),
    })?;
    let data = root.get("data").ok_or_else(|| PrismError::Parse {
        platform: "douyu".to_string(),
        message: "room list: missing data".to_string(),
    })?;
    let raw = data
        .get("rl")
        .and_then(Value::as_array)
        .ok_or_else(|| PrismError::Parse {
            platform: "douyu".to_string(),
            message: "room list: missing rl array".to_string(),
        })?;
    let mut rooms = Vec::new();
    for item in raw {
        if item.get("type").and_then(json_i64) != Some(1) {
            continue;
        }
        if item.get("vl").and_then(json_i64) == Some(1)
            || item.get("videoLoop").and_then(json_i64) == Some(1)
        {
            continue;
        }
        let Some(room_id) = item.get("rid").and_then(json_str_or_num) else {
            continue;
        };
        let title = item
            .get("rn")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if is_douyu_replay_title(&title) {
            continue;
        }
        let creator_name = item
            .get("nn")
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();
        let area = item.get("c2name").and_then(Value::as_str).unwrap_or("");
        let cover_url = item
            .get("rs16")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        rooms.push(RoomSnapshot {
            platform_id: "douyu".to_string(),
            room_id,
            title,
            creator_name,
            cover_url,
            is_live: true,
            domain: DomainClassifier::classify(area, &[]),
            aspect: AspectProfile::Auto,
            language: Some("zh".to_string()),
            content_rating: ContentRating::General,
            tags: if area.is_empty() {
                vec![]
            } else {
                vec![area.to_string()]
            },
            metadata: BTreeMap::new(),
        });
    }
    let pgcnt = data.get("pgcnt").and_then(json_i64).unwrap_or(0);
    let has_more = !raw.is_empty() && (pgcnt <= 0 || i64::from(page) < pgcnt);
    Ok(LiveRoomPage { rooms, has_more })
}

/// Parses Douyu `searchShow` JSON response.
pub fn parse_search_json(body: &str) -> PrismResult<LiveRoomPage> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "douyu".to_string(),
        message: format!("searchShow: invalid json: {e} ({})", snippet(body)),
    })?;
    let list = root
        .get("data")
        .and_then(|d| d.get("relateShow"))
        .and_then(Value::as_array)
        .ok_or_else(|| PrismError::Parse {
            platform: "douyu".to_string(),
            message: format!("searchShow: missing data.relateShow ({})", snippet(body)),
        })?;
    let mut rooms = Vec::new();
    for item in list {
        let Some(room_id) = item.get("rid").and_then(json_str_or_num) else {
            continue;
        };
        let title = item
            .get("roomName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let creator_name = item
            .get("nickName")
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();
        let area = item.get("cateName").and_then(Value::as_str).unwrap_or("");
        let is_live = item.get("isLive").and_then(json_i64) == Some(1)
            && item.get("roomType").and_then(json_i64).unwrap_or(0) == 0
            && item.get("videoLoop").and_then(json_i64).unwrap_or(0) == 0
            && !is_douyu_replay_title(&title);
        let cover_url = item
            .get("roomSrc")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        rooms.push(RoomSnapshot {
            platform_id: "douyu".to_string(),
            room_id,
            title,
            creator_name,
            cover_url,
            is_live,
            domain: DomainClassifier::classify(area, &[]),
            aspect: AspectProfile::Auto,
            language: Some("zh".to_string()),
            content_rating: ContentRating::General,
            tags: if area.is_empty() {
                vec![]
            } else {
                vec![area.to_string()]
            },
            metadata: BTreeMap::new(),
        });
    }
    let has_more = !rooms.is_empty();
    Ok(LiveRoomPage { rooms, has_more })
}

fn generate_did() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(1);
    md5_hex(format!("prism-douyu-did-{nanos}").as_bytes())
}

/// Async live adapter for Douyu with cached `getEncryption` signing descriptor.
pub struct DouyuAdapter {
    client: Arc<StealthTlsClient>,
    www_base: String,
    device_id: String,
    descriptor: Mutex<Option<DouyuDescriptor>>,
}

impl DouyuAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self::with_base_url(client, "https://www.douyu.com")
    }

    pub fn with_base_url(client: Arc<StealthTlsClient>, www_base: impl Into<String>) -> Self {
        Self {
            client,
            www_base: www_base.into().trim_end_matches('/').to_string(),
            device_id: generate_did(),
            descriptor: Mutex::new(None),
        }
    }

    fn effective_cookie(&self, user_cookie: Option<&str>) -> String {
        let uc = user_cookie.unwrap_or("").trim();
        if uc.is_empty() {
            format!("dy_did={}", self.device_id)
        } else if uc.contains("dy_did=") {
            uc.to_string()
        } else {
            format!("{uc}; dy_did={}", self.device_id)
        }
    }

    async fn get_descriptor(&self, cookie: &str) -> PrismResult<DouyuDescriptor> {
        let now = now_secs();
        if let Some(desc) = self.descriptor.lock().clone() {
            if desc.usable_at(now) {
                return Ok(desc);
            }
        }
        let url = format!(
            "{}/wgapi/livenc/liveweb/websec/getEncryption?did={}",
            self.www_base, self.device_id
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &api_headers(cookie),
                None,
                "douyu",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "douyu".to_string(),
            message: format!("getEncryption: invalid UTF-8: {e}"),
        })?;
        let root: Value = serde_json::from_str(&text).map_err(|e| PrismError::Parse {
            platform: "douyu".to_string(),
            message: format!("getEncryption: invalid json: {e}"),
        })?;
        let data = root.get("data").ok_or_else(|| PrismError::Parse {
            platform: "douyu".to_string(),
            message: "getEncryption: missing data".to_string(),
        })?;
        let desc = DouyuDescriptor::from_json(data, now).ok_or_else(|| PrismError::Parse {
            platform: "douyu".to_string(),
            message: "getEncryption: incomplete or unsafe descriptor".to_string(),
        })?;
        *self.descriptor.lock() = Some(desc.clone());
        Ok(desc)
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let rid = DouyuSite.parse_room_id(room_id)?;
        let ck = self.effective_cookie(cookie);
        let url = format!("{}/betard/{rid}", self.www_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &api_headers(&ck),
                None,
                "douyu",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "douyu".to_string(),
            message: format!("betard: invalid UTF-8: {e}"),
        })?;
        DouyuSite::parse_betard_json(&text)
    }

    async fn request_h5_play(
        &self,
        rid: &str,
        desc: &DouyuDescriptor,
        rate: i64,
        cdn: &str,
        ck: &str,
    ) -> PrismResult<String> {
        let tt = now_secs();
        let auth = desc.auth(rid, tt);
        let form = format!(
            "enc_data={}&tt={tt}&did={}&auth={auth}&cdn={}&rate={rate}&hevc=0&fa=0&ive=0&ver=Douyu_new&iar=0",
            percent_encode_component(&desc.enc_data),
            percent_encode_component(&self.device_id),
            percent_encode_component(cdn),
        );
        let mut headers = api_headers(ck);
        headers.insert(
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        );
        headers.insert("referer".to_string(), format!("{}/{rid}", self.www_base));
        let url = format!("{}/lapi/live/getH5PlayV1/{rid}", self.www_base);
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &url,
                &headers,
                Some(Bytes::from(form)),
                "douyu",
                NetworkMode::Direct,
            )
            .await?;
        String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "douyu".to_string(),
            message: format!("getH5PlayV1: invalid UTF-8: {e}"),
        })
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let rid = DouyuSite.parse_room_id(room_id)?;
        let ck = self.effective_cookie(cookie);
        let desc = self.get_descriptor(&ck).await?;
        let rate = quality_id.and_then(|s| s.parse::<i64>().ok()).unwrap_or(-1);
        let initial_text = self.request_h5_play(&rid, &desc, rate, "", &ck).await?;
        let (qualities, initial_lines, applied_rate) =
            parse_h5_play_json(&initial_text, &rid, "", &ck)?;
        let effective_rate = applied_rate.unwrap_or(rate);
        let cdns = parse_cdn_codes(&initial_text);

        // Fetch up to 4 reliable non-scdn CDNs ahead of scdn* edge nodes so relay
        // failover recovers automatically when an edge IP refuses connections.
        let mut preferred_lines: Vec<PlayLine> = Vec::new();
        let mut fallback_lines: Vec<PlayLine> = Vec::new();
        let mut seen_ids = std::collections::HashSet::new();
        let mut seen_urls = std::collections::HashSet::new();

        for cdn in cdns.into_iter().take(4) {
            let candidate_lines = if initial_lines.iter().any(|l| l.line_id == cdn) {
                initial_lines
                    .iter()
                    .filter(|l| l.line_id == cdn)
                    .cloned()
                    .collect::<Vec<_>>()
            } else {
                match self
                    .request_h5_play(&rid, &desc, effective_rate, &cdn, &ck)
                    .await
                {
                    Ok(body) => parse_h5_play_json(&body, &rid, &cdn, &ck)
                        .map(|(_, ls, _)| ls)
                        .unwrap_or_default(),
                    Err(_) => continue,
                }
            };
            for line in candidate_lines {
                if seen_ids.insert(line.line_id.clone()) && seen_urls.insert(line.url.clone()) {
                    if line.line_id.starts_with("scdn") {
                        fallback_lines.push(line);
                    } else {
                        preferred_lines.push(line);
                    }
                }
            }
        }
        for line in initial_lines {
            if seen_ids.insert(line.line_id.clone()) && seen_urls.insert(line.url.clone()) {
                if line.line_id.starts_with("scdn") {
                    fallback_lines.push(line);
                } else {
                    preferred_lines.push(line);
                }
            }
        }
        preferred_lines.extend(fallback_lines);

        Ok(PlayResolution {
            platform_id: "douyu".to_string(),
            room_id: rid,
            applied_quality_id: effective_rate.to_string(),
            qualities,
            lines: preferred_lines,
        })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let rid = DouyuSite.parse_room_id(room_id)?;
        // v5 connects anonymously to danmuproxy.douyu.com:8506 without extra headers.
        Ok(DanmakuEndpoint {
            platform_id: "douyu".to_string(),
            room_id: rid,
            urls: vec![DOUYU_DANMAKU_SERVER.to_string()],
            token: String::new(),
            uid: 0,
            buvid: String::new(),
            headers: BTreeMap::new(),
        })
    }

    pub async fn fetch_popular(&self, page: u32) -> PrismResult<LiveRoomPage> {
        let p = page.max(1);
        let url = format!("{}/japi/weblist/apinc/allpage/6/{p}", self.www_base);
        let mut headers = api_headers(&self.effective_cookie(None));
        headers.insert("referer".to_string(), format!("{}/search/", self.www_base));
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers,
                None,
                "douyu",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "douyu".to_string(),
            message: format!("popular: invalid UTF-8: {e}"),
        })?;
        parse_room_list_json(&text, p)
    }

    pub async fn search_rooms(&self, keyword: &str, page: u32) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            return Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            });
        }
        let encoded = percent_encode_component(trimmed);
        let url = format!(
            "{}/japi/search/api/searchShow?kw={encoded}&page={}&pageSize=20",
            self.www_base,
            page.max(1)
        );
        let mut headers = api_headers(&self.effective_cookie(None));
        headers.insert("referer".to_string(), format!("{}/search/", self.www_base));
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers,
                None,
                "douyu",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "douyu".to_string(),
            message: format!("searchShow: invalid UTF-8: {e}"),
        })?;
        parse_search_json(&text)
    }
}

pub struct DouyuSite;

impl DouyuSite {
    /// Normalizes a Douyu betard room JSON payload into a `RoomSnapshot`.
    pub fn parse_betard_json(json_str: &str) -> PrismResult<RoomSnapshot> {
        let root: Value = serde_json::from_str(json_str).map_err(|e| PrismError::Parse {
            platform: "douyu".to_string(),
            message: format!("invalid json: {e}"),
        })?;
        let room = root.get("room").unwrap_or(&root);

        let room_id = room
            .get("room_id")
            .and_then(|v| {
                v.as_i64()
                    .map(|n| n.to_string())
                    .or_else(|| v.as_str().map(ToString::to_string))
            })
            .ok_or_else(|| PrismError::Parse {
                platform: "douyu".to_string(),
                message: "missing `room_id`".to_string(),
            })?;

        let title = room
            .get("room_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let creator_name = room
            .get("nickname")
            .or_else(|| room.get("owner_name"))
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();
        let cover_url = room
            .get("room_pic")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let is_live = room.get("show_status").and_then(Value::as_i64) == Some(1)
            && room.get("videoLoop").and_then(Value::as_i64).unwrap_or(0) == 0;
        let cate = room
            .get("cate_name")
            .or_else(|| room.get("second_lvl_name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let domain = DomainClassifier::classify(cate, &[]);

        Ok(RoomSnapshot {
            platform_id: "douyu".to_string(),
            room_id,
            title,
            creator_name,
            cover_url,
            is_live,
            domain,
            aspect: AspectProfile::Auto,
            language: Some("zh".to_string()),
            content_rating: ContentRating::General,
            tags: if cate.is_empty() {
                vec![]
            } else {
                vec![cate.to_string()]
            },
            metadata: BTreeMap::new(),
        })
    }
}

impl LiveSite for DouyuSite {
    fn platform_id(&self) -> &'static str {
        "douyu"
    }

    fn display_name(&self) -> &'static str {
        "斗鱼"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "douyu.com" && !host.ends_with(".douyu.com") {
            return None;
        }
        // Check `?rid=<id>` (topic rooms) first
        if let Some((_, val)) = parsed.query_pairs().find(|(k, _)| k == "rid") {
            let digits: String = val.chars().take_while(char::is_ascii_digit).collect();
            if !digits.is_empty() {
                return Some(digits);
            }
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
            platform: "douyu".to_string(),
            message: format!("invalid douyu room id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core_types::ContentDomain;

    #[test]
    fn parses_douyu_outdoor_room_and_excludes_loop_replays() {
        let fixture = r#"{
            "room": {
                "room_id": 9999,
                "room_name": "新疆独库公路自驾",
                "nickname": "阿远在路上",
                "show_status": 1,
                "videoLoop": 0,
                "cate_name": "户外",
                "room_pic": "https://rpic.douyucdn.cn/cover.jpg"
            }
        }"#;
        let snap = DouyuSite::parse_betard_json(fixture).unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.domain, ContentDomain::TravelOutdoor);
    }

    #[test]
    fn descriptor_auth_matches_iterated_md5_and_enforces_round_cap() {
        let desc = DouyuDescriptor::from_json(
            &serde_json::json!({
                "key": "k1",
                "rand_str": "r1",
                "enc_data": "enc",
                "enc_time": 2,
                "expire_at": 2_000_000_000,
                "is_special": 0
            }),
            1_700_000_000,
        )
        .unwrap();
        let s1 = md5_hex(b"r1k1");
        let s2 = md5_hex(format!("{s1}k1").as_bytes());
        let expected = md5_hex(format!("{s2}k199991700000001").as_bytes());
        assert_eq!(desc.auth("9999", 1_700_000_001), expected);

        // Excessive enc_time > 4096 must be rejected
        assert!(DouyuDescriptor::from_json(
            &serde_json::json!({
                "key": "k1",
                "rand_str": "r1",
                "enc_data": "enc",
                "enc_time": 9999,
                "expire_at": 2_000_000_000
            }),
            1_700_000_000
        )
        .is_none());
    }

    #[test]
    fn parses_h5_play_json_joining_rtmp_url_and_rtmp_live() {
        let json = r#"{
            "error": 0,
            "data": {
                "rate": 0,
                "rtmp_cdn": "hw-h5",
                "rtmp_url": "https://cdn.douyucdn.cn/live",
                "rtmp_live": "9999.flv?expire=1800000000",
                "multirates": [{"name": "原画", "rate": 0}, {"name": "高清", "rate": 2}]
            }
        }"#;
        let (qualities, lines, applied) = parse_h5_play_json(json, "9999", "", "").unwrap();
        assert_eq!(qualities.len(), 2);
        assert_eq!(applied, Some(0));
        assert_eq!(lines[0].format, StreamFormat::Flv);
        assert_eq!(
            lines[0].url,
            "https://cdn.douyucdn.cn/live/9999.flv?expire=1800000000"
        );
        assert_eq!(lines[0].expires_at_ms, Some(1_800_000_000_000));
    }

    #[test]
    fn orders_non_scdn_cdns_ahead_of_scdn_edges() {
        let json = r#"{
            "error": 0,
            "data": {
                "rtmp_cdn": "scdnctanhhf",
                "cdnsWithName": [
                    {"name": "线路A", "cdn": "scdnct"},
                    {"name": "腾讯", "cdn": "tct-h5"},
                    {"name": "华为", "cdn": "hw-h5"},
                    {"name": "腾讯", "cdn": "tct-h5"}
                ]
            }
        }"#;
        assert_eq!(
            parse_cdn_codes(json),
            vec!["tct-h5", "hw-h5", "scdnctanhhf", "scdnct"]
        );
    }

    #[test]
    fn filters_replay_and_video_loop_rooms_from_popular_and_search() {
        let list_json = r#"{
            "data": {
                "pgcnt": 2,
                "rl": [
                    {"type": 1, "rid": 100, "rn": "【重播】PUBG黄金大奖赛D1", "nn": "赛事台", "c2name": "热门游戏"},
                    {"type": 1, "rid": 101, "rn": "正常直播间", "nn": "主播B", "vl": 1, "c2name": "户外"},
                    {"type": 1, "rid": 102, "rn": "真直播间", "nn": "主播C", "vl": 0, "c2name": "户外"}
                ]
            }
        }"#;
        let page = parse_room_list_json(list_json, 1).unwrap();
        assert_eq!(page.rooms.len(), 1);
        assert_eq!(page.rooms[0].room_id, "102");

        let search_json = r#"{
            "data": {
                "relateShow": [
                    {"rid": 200, "roomName": "这是录像 晚点见", "nickName": "A", "isLive": 1, "roomType": 0},
                    {"rid": 201, "roomName": "正常对局", "nickName": "B", "isLive": 1, "roomType": 0}
                ]
            }
        }"#;
        let sp = parse_search_json(search_json).unwrap();
        assert!(!sp.rooms[0].is_live);
        assert!(sp.rooms[1].is_live);
    }
}
