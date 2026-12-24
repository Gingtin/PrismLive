//! TikTok LIVE adapter: link-only anonymous lookup via
//! `www.tiktok.com/api-live/user/room/` and `webcast.tiktok.com/webcast/room/info/`,
//! plus nested `streamData` / `hevcStreamData` multi-tier FLV/HLS parsing.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::Value;
use url::Url;

use crate::{DomainClassifier, LiveSite};

pub const TIKTOK_ORIGIN: &str = "https://www.tiktok.com";
pub const TIKTOK_WEBCAST_ORIGIN: &str = "https://webcast.tiktok.com";
pub const TIKTOK_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
const TRUSTED_ROOTS: &[&str] = &[
    "tiktokcdn.com",
    "tiktokcdn-us.com",
    "tiktokcdn-eu.com",
    "tiktokv.com",
    "byteoversea.com",
];
const MISSING_USER_CODE: i64 = 19_881_007;

fn normalize_username(raw: &str) -> Option<String> {
    let v = raw.trim().to_ascii_lowercase();
    if v.is_empty() || v.len() > 24 || v.starts_with('.') || v.ends_with('.') {
        return None;
    }
    if v.bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.')
    {
        Some(v)
    } else {
        None
    }
}

fn is_long_id(raw: &str) -> bool {
    (15..=25).contains(&raw.len())
        && !raw.starts_with('0')
        && raw.bytes().all(|b| b.is_ascii_digit())
}

fn is_trusted_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    TRUSTED_ROOTS
        .iter()
        .any(|root| lower == *root || lower.ends_with(&format!(".{root}")))
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn headers(username: Option<&str>) -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), TIKTOK_UA.to_string());
    h.insert(
        "accept".to_string(),
        "application/json, text/plain, */*".to_string(),
    );
    h.insert("accept-language".to_string(), "en-US,en;q=0.9".to_string());
    h.insert("origin".to_string(), TIKTOK_ORIGIN.to_string());
    h.insert(
        "referer".to_string(),
        match username {
            Some(u) => format!("{TIKTOK_ORIGIN}/@{u}/live"),
            None => format!("{TIKTOK_ORIGIN}/live"),
        },
    );
    h
}

fn media_headers(username: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), TIKTOK_UA.to_string());
    h.insert("origin".to_string(), TIKTOK_ORIGIN.to_string());
    h.insert(
        "referer".to_string(),
        format!("{TIKTOK_ORIGIN}/@{username}/live"),
    );
    h
}

fn check_status(status: u16, body: &str, what: &str) -> PrismResult<()> {
    match status {
        200 => {
            if body.is_empty() {
                return Err(PrismError::SecurityPolicy(format!(
                    "tiktok {what}: empty response (anonymous refusal)"
                )));
            }
            Ok(())
        }
        400 => Err(PrismError::Parse {
            platform: "tiktok".to_string(),
            message: format!("{what}: HTTP 400"),
        }),
        401 | 403 => Err(PrismError::SecurityPolicy(format!(
            "tiktok {what}: HTTP {status}"
        ))),
        404 => Err(PrismError::NotFound(format!("tiktok {what}: HTTP 404"))),
        420 | 429 => Err(PrismError::RateLimited(format!(
            "tiktok {what}: HTTP {status}"
        ))),
        other => Err(PrismError::Network(format!("tiktok {what}: HTTP {other}"))),
    }
}

fn trusted_image(candidates: &[Option<&Value>]) -> Option<String> {
    for cand in candidates {
        let Some(raw) = cand.and_then(Value::as_str) else {
            continue;
        };
        let url_s = if raw.starts_with("//") {
            format!("https:{raw}")
        } else {
            raw.to_string()
        };
        let Ok(uri) = Url::parse(&url_s) else {
            continue;
        };
        if uri.scheme() == "https"
            && uri.username().is_empty()
            && uri.password().is_none()
            && uri.fragment().is_none()
            && uri.host_str().is_some_and(is_trusted_host)
        {
            return Some(uri.to_string());
        }
    }
    None
}

fn restriction_of(user: &Value, live: &Value) -> Option<&'static str> {
    if user.get("secret").and_then(Value::as_bool).unwrap_or(false) {
        return Some("private");
    }
    if live.get("liveSubOnly").and_then(json_i64) == Some(1) {
        return Some("subscribers_only");
    }
    if live
        .get("paidEvent")
        .and_then(|p| p.get("paid_type"))
        .and_then(json_i64)
        .unwrap_or(0)
        > 0
    {
        return Some("paid");
    }
    None
}

fn tier_sort(tier: &str, codec: &str) -> i32 {
    let base = match tier {
        "origin" => 10_000,
        "uhd_60" => 9_000,
        "hd_60" => 8_000,
        "uhd" => 7_000,
        "hd" => 6_000,
        "sd" => 5_000,
        "ld" => 4_000,
        "auto" => 3_000,
        _ => 1_000,
    };
    base + if codec == "h264" { 100 } else { 0 }
}

fn tier_label(tier: &str, codec: &str, label: &str) -> String {
    let base = if tier == "origin" {
        "原画"
    } else if !label.is_empty() {
        label
    } else {
        match tier {
            "uhd_60" => "超清 60 帧",
            "hd_60" => "高清 60 帧",
            "uhd" => "超清",
            "hd" => "高清",
            "sd" => "标清",
            "ld" => "流畅",
            "auto" => "自动",
            _ => tier,
        }
    };
    if codec == "h264" {
        base.to_string()
    } else {
        format!("{base} · H.265")
    }
}

fn extract_expire_ms(url: &Url) -> Option<i64> {
    let exp = url
        .query_pairs()
        .find(|(k, _)| k == "expire")
        .and_then(|(_, v)| v.parse::<i64>().ok())?;
    (exp > 0).then(|| exp.saturating_mul(1000))
}

#[derive(Default)]
struct StreamBucket {
    tier: String,
    codec: String,
    label: String,
    flv: Vec<Url>,
    hls: Vec<Url>,
}

fn parse_tiktok_streams(live: &Value, username: &str) -> (Vec<PlayQuality>, Vec<PlayLine>) {
    let mut buckets: BTreeMap<String, StreamBucket> = BTreeMap::new();
    for (container_key, fallback_codec) in [("streamData", "h264"), ("hevcStreamData", "h265")] {
        let Some(pull) = live.get(container_key).and_then(|c| c.get("pull_data")) else {
            continue;
        };
        let Some(raw_sd) = pull.get("stream_data").and_then(Value::as_str) else {
            continue;
        };
        let Ok(parsed_sd) = serde_json::from_str::<Value>(raw_sd) else {
            continue;
        };
        let Some(tiers) = parsed_sd.get("data").and_then(Value::as_object) else {
            continue;
        };
        let mut labels: HashMap<String, String> = HashMap::new();
        if let Some(list) = pull
            .get("options")
            .and_then(|o| o.get("qualities"))
            .and_then(Value::as_array)
        {
            for item in list {
                if let (Some(k), Some(n)) = (
                    item.get("sdk_key").and_then(Value::as_str),
                    item.get("name").and_then(Value::as_str),
                ) {
                    if !k.trim().is_empty() && !n.trim().is_empty() {
                        labels.insert(k.trim().to_ascii_lowercase(), n.trim().to_string());
                    }
                }
            }
        }
        for (raw_tier, entry) in tiers {
            let tier = raw_tier.trim().to_ascii_lowercase();
            if tier.is_empty() || tier == "ao" {
                continue;
            }
            let Some(main) = entry.get("main") else {
                continue;
            };
            let sdk = main
                .get("sdk_params")
                .and_then(Value::as_str)
                .and_then(|s| serde_json::from_str::<Value>(s).ok());
            let raw_codec = sdk
                .as_ref()
                .and_then(|s| s.get("VCodec").or_else(|| s.get("v_codec")))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let codec = match raw_codec.as_str() {
                "" => fallback_codec,
                "avc" | "h264" => "h264",
                "hevc" | "h265" | "bytevc1" => "h265",
                _ => continue,
            };
            let id = format!("{codec}:{tier}");
            let bucket = buckets.entry(id).or_insert_with(|| StreamBucket {
                tier: tier.clone(),
                codec: codec.to_string(),
                label: labels.get(&tier).cloned().unwrap_or_default(),
                flv: Vec::new(),
                hls: Vec::new(),
            });
            for (proto, target) in [("flv", &mut bucket.flv), ("hls", &mut bucket.hls)] {
                if let Some(u_str) = main.get(proto).and_then(Value::as_str) {
                    if let Ok(u) = Url::parse(u_str.trim()) {
                        if u.scheme() == "https"
                            && u.username().is_empty()
                            && u.password().is_none()
                            && u.fragment().is_none()
                            && u.host_str().is_some_and(is_trusted_host)
                            && !target.contains(&u)
                        {
                            target.push(u);
                        }
                    }
                }
            }
        }
    }

    let mut ordered: Vec<(String, StreamBucket)> = buckets
        .into_iter()
        .filter(|(_, b)| !b.flv.is_empty() || !b.hls.is_empty())
        .collect();
    ordered.sort_by(|a, b| {
        let a_h264 = a.1.codec == "h264";
        let b_h264 = b.1.codec == "h264";
        b_h264
            .cmp(&a_h264)
            .then_with(|| tier_sort(&b.1.tier, &b.1.codec).cmp(&tier_sort(&a.1.tier, &a.1.codec)))
            .then_with(|| a.0.cmp(&b.0))
    });

    let hdrs = media_headers(username);
    let mut qualities = Vec::new();
    let mut lines = Vec::new();
    for (id, b) in ordered {
        let c_name = if b.codec == "h264" { "avc" } else { "hevc" };
        qualities.push(PlayQuality {
            id: id.clone(),
            label: tier_label(&b.tier, &b.codec, &b.label),
            sort_order: tier_sort(&b.tier, &b.codec),
            codec: Some(c_name.to_string()),
        });
        for (i, u) in b.flv.into_iter().enumerate() {
            lines.push(PlayLine {
                line_id: if i == 0 {
                    format!("{id}|flv")
                } else {
                    format!("{id}|flv#{}", i + 1)
                },
                expires_at_ms: extract_expire_ms(&u),
                url: u.to_string(),
                format: StreamFormat::Flv,
                codec: Some(c_name.to_string()),
                headers: hdrs.clone(),
            });
        }
        for (i, u) in b.hls.into_iter().enumerate() {
            lines.push(PlayLine {
                line_id: if i == 0 {
                    format!("{id}|hls")
                } else {
                    format!("{id}|hls#{}", i + 1)
                },
                expires_at_ms: extract_expire_ms(&u),
                url: u.to_string(),
                format: StreamFormat::Hls,
                codec: Some(c_name.to_string()),
                headers: hdrs.clone(),
            });
        }
    }
    (qualities, lines)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TikTokLink {
    Username(String),
    LiveRoom(String),
}

impl TikTokLink {
    pub fn parse(raw: &str) -> Option<Self> {
        let uri = crate::sites::extract_first_url(raw)?;
        if !matches!(uri.scheme(), "http" | "https")
            || !uri.username().is_empty()
            || uri.password().is_some()
        {
            return None;
        }
        let host = uri.host_str()?.to_ascii_lowercase();
        if !matches!(
            host.as_str(),
            "tiktok.com" | "www.tiktok.com" | "m.tiktok.com"
        ) {
            return None;
        }
        let segs: Vec<&str> = uri.path_segments()?.filter(|s| !s.is_empty()).collect();
        if segs.iter().any(|s| *s == "." || *s == "..") {
            return None;
        }
        match segs.as_slice() {
            [at] if at.starts_with('@') => normalize_username(&at[1..]).map(Self::Username),
            [at, second] if at.starts_with('@') && second.eq_ignore_ascii_case("live") => {
                normalize_username(&at[1..]).map(Self::Username)
            }
            [a, b, room]
                if a.eq_ignore_ascii_case("share")
                    && b.eq_ignore_ascii_case("live")
                    && is_long_id(room) =>
            {
                Some(Self::LiveRoom((*room).to_string()))
            }
            _ => None,
        }
    }

    pub fn lookup(keyword: &str) -> Option<Self> {
        if let Some(link) = Self::parse(keyword) {
            return Some(link);
        }
        let t = keyword.trim();
        let candidate = t.strip_prefix('@').unwrap_or(t);
        normalize_username(candidate).map(Self::Username)
    }
}

pub struct TikTokSite;

impl LiveSite for TikTokSite {
    fn platform_id(&self) -> &'static str {
        "tiktok"
    }

    fn display_name(&self) -> &'static str {
        "TikTok LIVE"
    }

    fn try_parse_url(&self, raw_url: &str) -> Option<String> {
        match TikTokLink::parse(raw_url)? {
            TikTokLink::Username(u) => Some(u),
            TikTokLink::LiveRoom(_) => None,
        }
    }

    fn parse_room_id(&self, raw: &str) -> PrismResult<String> {
        let trimmed = raw.trim();
        if let Some(u) = self.try_parse_url(trimmed) {
            return Ok(u);
        }
        let bare = trimmed.strip_prefix('@').unwrap_or(trimmed);
        normalize_username(bare).ok_or_else(|| {
            PrismError::InvalidArgument(format!("invalid tiktok username `{trimmed}`"))
        })
    }
}

fn parse_user_room_json(
    body: &str,
    username: &str,
) -> PrismResult<(RoomSnapshot, Option<&'static str>, Value)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "tiktok".to_string(),
        message: format!("user/room: invalid JSON: {e}"),
    })?;
    let code = root
        .get("statusCode")
        .and_then(json_i64)
        .ok_or_else(|| PrismError::Parse {
            platform: "tiktok".to_string(),
            message: "user/room: missing statusCode".to_string(),
        })?;
    if code != 0 {
        let msg = root.get("message").and_then(Value::as_str).unwrap_or("");
        let lower = msg.to_ascii_lowercase();
        if code == MISSING_USER_CODE || lower.contains("not exist") || lower.contains("not_found") {
            return Err(PrismError::NotFound(format!(
                "tiktok user `{username}` not found"
            )));
        }
        return Err(PrismError::Parse {
            platform: "tiktok".to_string(),
            message: format!("user/room: statusCode {code} {msg}"),
        });
    }
    let data = root.get("data").ok_or_else(|| PrismError::Parse {
        platform: "tiktok".to_string(),
        message: "user/room: missing data".to_string(),
    })?;
    let user = data.get("user").ok_or_else(|| PrismError::Parse {
        platform: "tiktok".to_string(),
        message: "user/room: missing user".to_string(),
    })?;
    let live = data.get("liveRoom").ok_or_else(|| PrismError::Parse {
        platform: "tiktok".to_string(),
        message: "user/room: missing liveRoom".to_string(),
    })?;
    let actual = user
        .get("uniqueId")
        .and_then(Value::as_str)
        .and_then(normalize_username)
        .ok_or_else(|| PrismError::Parse {
            platform: "tiktok".to_string(),
            message: "user/room: invalid uniqueId".to_string(),
        })?;
    if actual != username {
        return Err(PrismError::Parse {
            platform: "tiktok".to_string(),
            message: format!("user/room: asked `{username}`, got `{actual}`"),
        });
    }
    let status = live
        .get("status")
        .or_else(|| user.get("status"))
        .and_then(json_i64);
    let is_live = status == Some(2);
    let restriction = if is_live {
        restriction_of(user, live)
    } else {
        None
    };
    let nick = user
        .get("nickname")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let raw_title = live
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let title = if raw_title.is_empty() {
        nick.clone()
    } else {
        raw_title.to_string()
    };
    let mut metadata = BTreeMap::new();
    if let Some(uid) = user.get("id").and_then(Value::as_str) {
        metadata.insert("user_id".to_string(), uid.to_string());
    }
    if let Some(rid) = user.get("roomId").and_then(Value::as_str) {
        if is_long_id(rid) {
            metadata.insert("live_room_id".to_string(), rid.to_string());
        }
    }
    if let Some(r) = restriction {
        metadata.insert("restriction".to_string(), r.to_string());
    }
    if is_live {
        if let Some(cnt) = live
            .get("liveRoomStats")
            .and_then(|s| s.get("userCount"))
            .and_then(json_i64)
        {
            metadata.insert("online_viewers".to_string(), cnt.to_string());
        }
    }
    let snap = RoomSnapshot {
        platform_id: "tiktok".to_string(),
        room_id: username.to_string(),
        title: title.clone(),
        creator_name: if nick.is_empty() {
            username.to_string()
        } else {
            nick
        },
        cover_url: trusted_image(&[live.get("coverUrl"), live.get("squareCoverImg")]),
        is_live,
        domain: DomainClassifier::classify("TikTok LIVE", &[title]),
        aspect: AspectProfile::Portrait9x16,
        language: None,
        content_rating: ContentRating::General,
        tags: vec!["TikTok LIVE".to_string()],
        metadata,
    };
    Ok((snap, restriction, live.clone()))
}

pub struct TikTokAdapter {
    http: Arc<StealthTlsClient>,
    origin: String,
    webcast_origin: String,
}

impl TikTokAdapter {
    pub fn new(http: Arc<StealthTlsClient>) -> Self {
        Self {
            http,
            origin: TIKTOK_ORIGIN.to_string(),
            webcast_origin: TIKTOK_WEBCAST_ORIGIN.to_string(),
        }
    }

    pub fn with_base_urls(
        http: Arc<StealthTlsClient>,
        origin: impl Into<String>,
        webcast_origin: impl Into<String>,
    ) -> Self {
        Self {
            http,
            origin: origin.into().trim_end_matches('/').to_string(),
            webcast_origin: webcast_origin.into().trim_end_matches('/').to_string(),
        }
    }

    async fn fetch_user_room(
        &self,
        username: &str,
    ) -> PrismResult<(RoomSnapshot, Option<&'static str>, Value)> {
        let url = format!(
            "{}/api-live/user/room/?aid=1988&sourceType=54&staleTime=600000&uniqueId={username}",
            self.origin
        );
        let resp = self
            .http
            .send_request_full(
                Method::GET,
                &url,
                &headers(Some(username)),
                None,
                "tiktok",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let status = resp.status;
        let body = String::from_utf8_lossy(&resp.body);
        check_status(status, &body, "user/room")?;
        parse_user_room_json(&body, username)
    }

    async fn fetch_owner(&self, live_room_id: &str) -> PrismResult<String> {
        let url = format!(
            "{}/webcast/room/info/?aid=1988&room_id={live_room_id}",
            self.webcast_origin
        );
        let resp = self
            .http
            .send_request_full(
                Method::GET,
                &url,
                &headers(None),
                None,
                "tiktok",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let status = resp.status;
        let body = String::from_utf8_lossy(&resp.body);
        check_status(status, &body, "room/info")?;
        let root: Value = serde_json::from_str(&body).map_err(|e| PrismError::Parse {
            platform: "tiktok".to_string(),
            message: format!("room/info: invalid JSON: {e}"),
        })?;
        if root.get("status_code").and_then(json_i64) != Some(0) {
            return Err(PrismError::NotFound(format!(
                "tiktok live room `{live_room_id}` not found"
            )));
        }
        root.get("data")
            .and_then(|d| d.get("owner"))
            .and_then(|o| o.get("display_id"))
            .and_then(Value::as_str)
            .and_then(normalize_username)
            .ok_or_else(|| PrismError::Parse {
                platform: "tiktok".to_string(),
                message: "room/info: missing owner display_id".to_string(),
            })
    }

    pub async fn fetch_popular(&self) -> PrismResult<LiveRoomPage> {
        // TikTok has no anonymous public directory.
        Ok(LiveRoomPage {
            rooms: Vec::new(),
            has_more: false,
        })
    }

    pub async fn search_rooms(&self, keyword: &str, page: u32) -> PrismResult<LiveRoomPage> {
        if page != 1 {
            return Ok(LiveRoomPage {
                rooms: Vec::new(),
                has_more: false,
            });
        }
        let Some(link) = TikTokLink::lookup(keyword) else {
            return Ok(LiveRoomPage {
                rooms: Vec::new(),
                has_more: false,
            });
        };
        let username = match link {
            TikTokLink::Username(u) => u,
            TikTokLink::LiveRoom(rid) => match self.fetch_owner(&rid).await {
                Ok(u) => u,
                Err(PrismError::NotFound(_)) => {
                    return Ok(LiveRoomPage {
                        rooms: Vec::new(),
                        has_more: false,
                    })
                }
                Err(e) => return Err(e),
            },
        };
        match self.fetch_room_detail(&username, None).await {
            Ok(room) => Ok(LiveRoomPage {
                rooms: vec![room],
                has_more: false,
            }),
            Err(PrismError::NotFound(_)) => Ok(LiveRoomPage {
                rooms: Vec::new(),
                has_more: false,
            }),
            Err(e) => Err(e),
        }
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let username = TikTokSite.parse_room_id(room_id)?;
        let (snap, _, _) = self.fetch_user_room(&username).await?;
        Ok(snap)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let username = TikTokSite.parse_room_id(room_id)?;
        let (snap, restriction, live) = self.fetch_user_room(&username).await?;
        if !snap.is_live {
            return Err(PrismError::StreamUnavailable(format!(
                "tiktok @{username}: offline"
            )));
        }
        if let Some(r) = restriction {
            return Err(PrismError::StreamUnavailable(format!(
                "tiktok @{username}: restricted ({r})"
            )));
        }
        let (qualities, lines) = parse_tiktok_streams(&live, &username);
        if lines.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "tiktok @{username}: live without playable streams"
            )));
        }
        let wanted = quality_id
            .and_then(|w| qualities.iter().find(|q| q.id == w).map(|q| q.id.clone()))
            .unwrap_or_else(|| {
                qualities
                    .first()
                    .map(|q| q.id.clone())
                    .unwrap_or_else(|| "h264:origin".to_string())
            });
        let selected: Vec<PlayLine> = lines
            .into_iter()
            .filter(|l| l.line_id.starts_with(&format!("{wanted}|")))
            .collect();
        Ok(PlayResolution {
            platform_id: "tiktok".to_string(),
            room_id: username,
            applied_quality_id: wanted,
            qualities,
            lines: selected,
        })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        _room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        Err(PrismError::InvalidArgument(
            "tiktok has no danmaku support in v5 baseline".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tiktok_links_and_nested_stream_data() {
        assert_eq!(
            TikTokLink::parse("https://www.tiktok.com/@Demo.User/live"),
            Some(TikTokLink::Username("demo.user".to_string()))
        );
        assert_eq!(
            TikTokLink::parse("https://www.tiktok.com/share/live/7400000000000000001"),
            Some(TikTokLink::LiveRoom("7400000000000000001".to_string()))
        );
        assert_eq!(
            TikTokLink::parse("https://www.tiktok.com/@demo/video/123"),
            None
        );

        let body = r#"{
            "statusCode":0,
            "data":{
                "user":{"uniqueId":"demo","nickname":"Demo","id":"7000000000000000001","secret":false},
                "liveRoom":{
                    "status":2,
                    "title":"Evening Chat",
                    "streamData":{"pull_data":{"options":{"qualities":[{"sdk_key":"hd","name":"720p"}]},"stream_data":"{\"data\":{\"origin\":{\"main\":{\"flv\":\"https://pull.tiktokcdn-us.com/o.flv?expire=1900000000\",\"hls\":\"https://pull.tiktokcdn-us.com/o.m3u8\"}},\"hd\":{\"main\":{\"flv\":\"https://pull.tiktokcdn.com/h.flv\"}}}}"}}
                }
            }
        }"#;
        let (snap, restr, live) = parse_user_room_json(body, "demo").unwrap();
        assert!(snap.is_live);
        assert!(restr.is_none());
        let (qs, ls) = parse_tiktok_streams(&live, "demo");
        assert_eq!(qs.len(), 2);
        assert_eq!(qs[0].id, "h264:origin");
        assert_eq!(ls.len(), 3);
        assert_eq!(ls[0].expires_at_ms, Some(1_900_000_000_000));
    }

    #[test]
    fn empty_body_reports_anonymous_refusal() {
        assert!(matches!(
            check_status(200, "", "user/room"),
            Err(PrismError::SecurityPolicy(_))
        ));
    }
}
