//! Steam Broadcasts adapter: trending directory HTML (`allcontenthome`),
//! mini profile JSON / watch page fallback, vanity XML resolution,
//! `getbroadcastinfo`, `getbroadcastmpd`, and HLS master playlist validation.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::Value;
use url::Url;

use crate::crypto::percent_encode_component;
use crate::hls::parse_hls_master_variants;
use crate::{DomainClassifier, LiveSite};

pub const STEAM_ORIGIN: &str = "https://steamcommunity.com";
pub const STEAM_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
const STEAM_ACCOUNT_BASE: u64 = 76561197960265728;
const STEAM_DEFAULT_AVATAR_HASH: &str = "fef49e7fa7e1997310d705b2a6158ff8dc1cdfeb";
const STEAM_PAGE_SIZE: u32 = 10;

fn is_steam_id(value: &str) -> bool {
    value.len() == 17 && value.starts_with("7656119") && value.bytes().all(|b| b.is_ascii_digit())
}

fn is_vanity(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn json_flag(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        _ => false,
    }
}

fn directory_headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), STEAM_UA.to_string());
    h.insert("accept".to_string(), "text/html, */*; q=0.8".to_string());
    h.insert("accept-language".to_string(), "en-US,en;q=0.9".to_string());
    h.insert(
        "referer".to_string(),
        format!("{STEAM_ORIGIN}/?subsection=broadcasts"),
    );
    h.insert("x-requested-with".to_string(), "XMLHttpRequest".to_string());
    h
}

fn room_headers(steam_id: &str, json: bool) -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), STEAM_UA.to_string());
    h.insert(
        "accept".to_string(),
        if json {
            "application/json, text/javascript, */*; q=0.8"
        } else {
            "text/html,application/xhtml+xml,*/*;q=0.8"
        }
        .to_string(),
    );
    h.insert("accept-language".to_string(), "en-US,en;q=0.9".to_string());
    h.insert(
        "referer".to_string(),
        format!("{STEAM_ORIGIN}/broadcast/watch/{steam_id}"),
    );
    if json {
        h.insert("x-requested-with".to_string(), "XMLHttpRequest".to_string());
    }
    h
}

fn xml_headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), STEAM_UA.to_string());
    h.insert(
        "accept".to_string(),
        "text/xml, application/xml, */*; q=0.8".to_string(),
    );
    h.insert("accept-language".to_string(), "en-US,en;q=0.9".to_string());
    h
}

fn media_headers(steam_id: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), STEAM_UA.to_string());
    h.insert("origin".to_string(), STEAM_ORIGIN.to_string());
    h.insert(
        "referer".to_string(),
        format!("{STEAM_ORIGIN}/broadcast/watch/{steam_id}"),
    );
    h
}

fn check_http_status(status: u16, what: &str) -> PrismResult<()> {
    match status {
        200 => Ok(()),
        400 | 422 => Err(PrismError::Parse {
            platform: "steambroadcast".to_string(),
            message: format!("{what}: HTTP {status}"),
        }),
        401 | 403 => Err(PrismError::SecurityPolicy(format!(
            "steambroadcast {what}: HTTP {status}"
        ))),
        404 => Err(PrismError::NotFound(format!(
            "steambroadcast {what}: HTTP 404"
        ))),
        429 => Err(PrismError::RateLimited(format!(
            "steambroadcast {what}: HTTP 429"
        ))),
        other => Err(PrismError::Network(format!(
            "steambroadcast {what}: HTTP {other}"
        ))),
    }
}

fn decode_entities(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&nbsp;", " ")
}

fn strip_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    decode_entities(&out)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{name}=");
    let idx = lower.find(&needle)?;
    let rest = tag[idx + needle.len()..].trim_start();
    let quote = rest.as_bytes().first().copied()?;
    if quote == b'"' || quote == b'\'' {
        let content = &rest[1..];
        let end = content.find(quote as char)?;
        Some(decode_entities(&content[..end]))
    } else {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>')
            .unwrap_or(rest.len());
        Some(decode_entities(&rest[..end]))
    }
}

fn extract_classed_text(block: &str, class_name: &str) -> String {
    let Some(pos) = block.find(class_name) else {
        return String::new();
    };
    let after = &block[pos..];
    let Some(gt) = after.find('>') else {
        return String::new();
    };
    let content = &after[gt + 1..];
    let end = content.find("</div>").or_else(|| content.find("</span>"));
    let slice = match end {
        Some(e) => &content[..e],
        None => content,
    };
    strip_tags(slice)
}

fn normalize_thumbnail(raw: Option<&str>, steam_id: &str) -> Option<String> {
    let val = raw?.trim();
    let uri = Url::parse(val).ok()?;
    if uri.scheme() != "https"
        || !uri.username().is_empty()
        || uri.password().is_some()
        || uri.fragment().is_some()
        || uri
            .host_str()
            .is_none_or(|h| !h.eq_ignore_ascii_case("steambroadcast.akamaized.net"))
        || !uri.path().starts_with(&format!("/broadcast/{steam_id}/"))
    {
        return None;
    }
    Some(uri.to_string())
}

fn normalize_avatar(raw: Option<&str>) -> Option<String> {
    let val = raw?.trim();
    let uri = Url::parse(val).ok()?;
    if uri.scheme() != "https"
        || uri.host_str().is_none()
        || !uri.username().is_empty()
        || uri.password().is_some()
        || uri.fragment().is_some()
    {
        return None;
    }
    let host = uri.host_str()?.to_ascii_lowercase();
    if host.starts_with("avatars.") && host.ends_with(".steamstatic.com") {
        let path = uri.path();
        let file = path.rsplit('/').next().unwrap_or("");
        let hash = file
            .strip_suffix("_full.jpg")
            .or_else(|| file.strip_suffix("_medium.jpg"))
            .or_else(|| file.strip_suffix(".jpg"))
            .unwrap_or("");
        if hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            if hash.eq_ignore_ascii_case(STEAM_DEFAULT_AVATAR_HASH) {
                return None;
            }
            return Some(format!("https://{host}/{hash}_full.jpg"));
        }
    }
    Some(uri.to_string())
}

fn strip_broadcast_suffix(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 10 && trimmed[trimmed.len() - 10..].eq_ignore_ascii_case(": broadcast") {
        trimmed[..trimmed.len() - 10].trim().to_string()
    } else if let Some(idx) = trimmed.to_ascii_lowercase().rfind(": broadcast") {
        if trimmed[idx..].trim().eq_ignore_ascii_case(": broadcast") {
            trimmed[..idx].trim().to_string()
        } else {
            trimmed.to_string()
        }
    } else {
        trimmed.to_string()
    }
}

fn steam_origin_ok(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    value.len() <= 255 && (lower == "steamserver.net" || lower.ends_with(".steamserver.net"))
}

fn validate_master_and_auth(
    hls_url: &str,
    cdn_auth: Option<&str>,
    steam_id: &str,
) -> PrismResult<Url> {
    let uri = Url::parse(hls_url).map_err(|_| PrismError::Parse {
        platform: "steambroadcast".to_string(),
        message: "getbroadcastmpd: invalid hls_url".to_string(),
    })?;
    let host = uri.host_str().unwrap_or("").to_ascii_lowercase();
    let expected_prefix = format!("/broadcast/{steam_id}/");
    let origin_ok = uri
        .query_pairs()
        .find(|(k, _)| k == "broadcast_origin")
        .is_some_and(|(_, v)| steam_origin_ok(&v));
    if uri.scheme() != "https"
        || !uri.username().is_empty()
        || uri.password().is_some()
        || uri.fragment().is_some()
        || (host != "steamcontent.com" && !host.ends_with(".steamcontent.com"))
        || !uri.path().starts_with(&expected_prefix)
        || !uri.path().contains("/hls_manifest/0/")
        || !uri.path().ends_with("/master.m3u8")
        || !origin_ok
    {
        return Err(PrismError::Parse {
            platform: "steambroadcast".to_string(),
            message: "getbroadcastmpd: hls_url failed Steam CDN checks".to_string(),
        });
    }
    let Some(raw_auth) = cdn_auth else {
        return Ok(uri);
    };
    let auth = raw_auth.trim().trim_start_matches(['&', '?']);
    if auth.is_empty() {
        return Ok(uri);
    }
    if auth.len() > 4096 || auth.bytes().any(|b| b.is_ascii_whitespace() || b == b'#') {
        return Err(PrismError::Parse {
            platform: "steambroadcast".to_string(),
            message: "getbroadcastmpd: invalid cdn_auth_url_parameters".to_string(),
        });
    }
    if auth
        .split('&')
        .any(|p| p.split('=').next() == Some("broadcast_origin"))
    {
        return Err(PrismError::Parse {
            platform: "steambroadcast".to_string(),
            message: "getbroadcastmpd: cdn_auth_url_parameters overrides broadcast_origin"
                .to_string(),
        });
    }
    Url::parse(&format!("{uri}&{auth}")).map_err(|_| PrismError::Parse {
        platform: "steambroadcast".to_string(),
        message: "getbroadcastmpd: failed appending cdn_auth_url_parameters".to_string(),
    })
}

fn parse_hidden_input(html: &str, name: &str) -> Option<u32> {
    let target = format!("name=\"{name}\"");
    let pos = html.find(&target)?;
    let start = html[..pos].rfind('<')?;
    let end = html[pos..].find('>')? + pos;
    extract_attr(&html[start..=end], "value")?
        .parse::<u32>()
        .ok()
}

fn parse_directory_html(html: &str, page: u32) -> LiveRoomPage {
    let mut seen = HashSet::new();
    let mut rooms = Vec::new();
    let parts: Vec<&str> = html.split("Broadcast_Card").collect();
    for block in parts.iter().skip(1) {
        let Some(href_idx) = block.find("/broadcast/watch/") else {
            continue;
        };
        let after = &block[href_idx + "/broadcast/watch/".len()..];
        let id: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !is_steam_id(&id) || !seen.insert(id.clone()) {
            continue;
        }
        let content_type =
            strip_broadcast_suffix(&extract_classed_text(block, "apphub_CardContentType"));
        let game = extract_classed_text(block, "apphub_CardContentTitle");
        let author = extract_classed_text(block, "apphub_CardContentAuthorName");
        let preview_src = block.find("apphub_CardContentPreviewImage").and_then(|p| {
            let start = block[..p].rfind('<')?;
            let end = block[p..].find('>')? + p;
            extract_attr(&block[start..=end], "src")
        });
        let title = if content_type.is_empty() {
            game.clone()
        } else {
            content_type
        };
        let creator = if author == id { String::new() } else { author };
        let mut metadata = BTreeMap::new();
        let viewers = extract_classed_text(block, "apphub_CardContentViewers");
        if !viewers.is_empty() {
            let digits: String = viewers.chars().filter(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() && digits.len() <= 12 {
                metadata.insert("online_viewers".to_string(), digits);
            }
        }
        let cover_url = normalize_thumbnail(preview_src.as_deref(), &id);
        rooms.push(RoomSnapshot {
            platform_id: "steambroadcast".to_string(),
            room_id: id,
            title: title.clone(),
            creator_name: creator,
            cover_url,
            is_live: true,
            domain: DomainClassifier::classify(&game, &[title]),
            aspect: AspectProfile::Landscape16x9,
            language: None,
            content_rating: ContentRating::General,
            tags: if game.is_empty() {
                Vec::new()
            } else {
                vec![game]
            },
            metadata,
        });
    }
    let next_p = parse_hidden_input(html, "p");
    let next_off = parse_hidden_input(html, "broadcastsoffset");
    let has_more = !rooms.is_empty()
        && next_p == Some(page.saturating_add(1))
        && next_off == Some(page.saturating_mul(STEAM_PAGE_SIZE));
    LiveRoomPage { rooms, has_more }
}

fn parse_vanity_xml(body: &str) -> PrismResult<Option<String>> {
    if let (Some(start), Some(end)) = (body.find("<steamID64>"), body.find("</steamID64>")) {
        let id = body[start + "<steamID64>".len()..end].trim();
        if is_steam_id(id) {
            return Ok(Some(id.to_string()));
        }
    }
    if body.contains("<error>") {
        return Ok(None);
    }
    Err(PrismError::Parse {
        platform: "steambroadcast".to_string(),
        message: "profile XML missing steamID64".to_string(),
    })
}

fn parse_miniprofile(body: &str, steam_id: &str) -> PrismResult<(String, Option<String>)> {
    let val: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "steambroadcast".to_string(),
        message: format!("miniprofile: invalid JSON: {e}"),
    })?;
    let name = val
        .get("persona_name")
        .and_then(Value::as_str)
        .ok_or_else(|| PrismError::Parse {
            platform: "steambroadcast".to_string(),
            message: "miniprofile: missing persona_name".to_string(),
        })?;
    let cleaned = decode_entities(name)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let final_name = if cleaned == steam_id {
        String::new()
    } else {
        cleaned
    };
    let avatar = normalize_avatar(val.get("avatar_url").and_then(Value::as_str));
    Ok((final_name, avatar))
}

fn parse_watch_broadcaster(html: &str, steam_id: &str) -> PrismResult<String> {
    if !html.contains("data-broadcastsinfo") {
        return Err(PrismError::NotFound(format!(
            "steambroadcast watch page of {steam_id} has no broadcast config"
        )));
    }
    let title = html
        .find("og:title")
        .and_then(|pos| {
            let start = html[..pos].rfind('<')?;
            let end = html[pos..].find('>')? + pos;
            extract_attr(&html[start..=end], "content")
        })
        .unwrap_or_default();
    if let (Some(left), Some(right)) = (title.find("::"), title.rfind("::")) {
        if right > left + 2 {
            let name = title[left + 2..right].trim();
            return Ok(if name == steam_id {
                String::new()
            } else {
                name.to_string()
            });
        }
    }
    Ok(String::new())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SteamState {
    Live,
    Replay,
    Offline,
    AccountRestricted,
    Unknown,
}

#[derive(Debug, Clone)]
struct SteamBroadcastInfo {
    state: SteamState,
    restriction: Option<&'static str>,
    broadcast_id: Option<String>,
    title: String,
    game: String,
    cover: Option<String>,
    viewers: Option<i64>,
    master: Option<Url>,
}

fn parse_mpd_json(body: &str, steam_id: &str) -> PrismResult<SteamBroadcastInfo> {
    let val: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "steambroadcast".to_string(),
        message: format!("getbroadcastmpd: invalid JSON: {e}"),
    })?;
    let success = val
        .get("success")
        .and_then(Value::as_str)
        .ok_or_else(|| PrismError::Parse {
            platform: "steambroadcast".to_string(),
            message: "getbroadcastmpd: missing success".to_string(),
        })?
        .trim()
        .to_ascii_lowercase();
    let (state, restriction) = match success.as_str() {
        "ready" => (
            if json_flag(val.get("is_replay")) {
                SteamState::Replay
            } else {
                SteamState::Live
            },
            None,
        ),
        "missing_subscription" => (SteamState::Live, Some("subscribers_only")),
        "unavailable" | "offline" | "not_live" | "no_broadcast" => (SteamState::Offline, None),
        "user_restricted" => (SteamState::AccountRestricted, Some("account_restricted")),
        _ => (SteamState::Unknown, None),
    };
    let master = if success == "ready" {
        match val.get("hls_url").and_then(Value::as_str) {
            Some(hls) => Some(validate_master_and_auth(
                hls,
                val.get("cdn_auth_url_parameters").and_then(Value::as_str),
                steam_id,
            )?),
            None => None,
        }
    } else {
        None
    };
    let broadcast_id = val
        .get("broadcastid")
        .and_then(|v| {
            v.as_str()
                .map(|s| s.trim().to_string())
                .or_else(|| v.as_u64().map(|n| n.to_string()))
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })
        .filter(|s| !s.is_empty() && s != "0" && s.bytes().all(|b| b.is_ascii_digit()));
    Ok(SteamBroadcastInfo {
        state,
        restriction,
        broadcast_id,
        title: val
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
        game: String::new(),
        cover: None,
        viewers: val
            .get("num_viewers")
            .and_then(json_i64)
            .filter(|&v| v >= 0),
        master,
    })
}

fn parse_info_json(body: &str, steam_id: &str) -> PrismResult<SteamBroadcastInfo> {
    let val: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "steambroadcast".to_string(),
        message: format!("getbroadcastinfo: invalid JSON: {e}"),
    })?;
    let success = val.get("success").and_then(json_i64).unwrap_or(-1);
    if success != 1 && success != 42 {
        return Err(PrismError::Parse {
            platform: "steambroadcast".to_string(),
            message: format!("getbroadcastinfo: unexpected success {success}"),
        });
    }
    if success == 42 || !json_flag(val.get("is_online")) {
        return Ok(SteamBroadcastInfo {
            state: SteamState::Offline,
            restriction: None,
            broadcast_id: None,
            title: String::new(),
            game: String::new(),
            cover: None,
            viewers: None,
            master: None,
        });
    }
    let game = decode_entities(val.get("app_title").and_then(Value::as_str).unwrap_or(""))
        .trim()
        .to_string();
    let raw_title = decode_entities(val.get("title").and_then(Value::as_str).unwrap_or(""))
        .trim()
        .to_string();
    Ok(SteamBroadcastInfo {
        state: if json_flag(val.get("is_replay")) {
            SteamState::Replay
        } else {
            SteamState::Live
        },
        restriction: None,
        broadcast_id: None,
        title: if raw_title.is_empty() {
            game.clone()
        } else {
            raw_title
        },
        game,
        cover: normalize_thumbnail(val.get("thumbnail_url").and_then(Value::as_str), steam_id),
        viewers: val
            .get("viewer_count")
            .and_then(json_i64)
            .filter(|&v| v >= 0),
        master: None,
    })
}

pub struct SteamBroadcastSite;

impl SteamBroadcastSite {
    pub fn vanity_from_url(raw: &str) -> Option<String> {
        let uri = crate::sites::extract_first_url(raw)?;
        if !matches!(uri.scheme(), "http" | "https")
            || !uri.username().is_empty()
            || uri.password().is_some()
            || !uri
                .host_str()
                .is_some_and(|h| h.eq_ignore_ascii_case("steamcommunity.com"))
        {
            return None;
        }
        let segs: Vec<&str> = uri.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["id", name] if is_vanity(name) => Some((*name).to_string()),
            _ => None,
        }
    }
}

impl LiveSite for SteamBroadcastSite {
    fn platform_id(&self) -> &'static str {
        "steambroadcast"
    }

    fn display_name(&self) -> &'static str {
        "Steam Broadcasts"
    }

    fn try_parse_url(&self, raw_url: &str) -> Option<String> {
        let uri = crate::sites::extract_first_url(raw_url)?;
        if !matches!(uri.scheme(), "http" | "https")
            || !uri.username().is_empty()
            || uri.password().is_some()
            || !uri
                .host_str()
                .is_some_and(|h| h.eq_ignore_ascii_case("steamcommunity.com"))
        {
            return None;
        }
        let segs: Vec<&str> = uri.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["broadcast", "watch", id] | ["profiles", id] if is_steam_id(id) => {
                Some((*id).to_string())
            }
            _ => None,
        }
    }

    fn parse_room_id(&self, raw: &str) -> PrismResult<String> {
        let trimmed = raw.trim();
        if is_steam_id(trimmed) {
            return Ok(trimmed.to_string());
        }
        if let Some(id) = self.try_parse_url(trimmed) {
            return Ok(id);
        }
        Err(PrismError::InvalidArgument(format!(
            "invalid steam broadcast id `{trimmed}`"
        )))
    }
}

pub struct SteamBroadcastAdapter {
    http: Arc<StealthTlsClient>,
    origin: String,
}

impl SteamBroadcastAdapter {
    pub fn new(http: Arc<StealthTlsClient>) -> Self {
        Self {
            http,
            origin: STEAM_ORIGIN.to_string(),
        }
    }

    pub fn with_base_url(http: Arc<StealthTlsClient>, origin: impl Into<String>) -> Self {
        Self {
            http,
            origin: origin.into().trim_end_matches('/').to_string(),
        }
    }

    async fn get_text(
        &self,
        url: &str,
        headers: HashMap<String, String>,
        what: &str,
    ) -> PrismResult<String> {
        let resp = self
            .http
            .send_request_full(
                Method::GET,
                url,
                &headers,
                None,
                "steambroadcast",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        check_http_status(resp.status, what)?;
        Ok(String::from_utf8_lossy(&resp.body).into_owned())
    }

    async fn resolve_vanity(&self, vanity: &str) -> PrismResult<Option<String>> {
        let url = format!(
            "{}/id/{}/?xml=1",
            self.origin,
            percent_encode_component(vanity)
        );
        let body = self.get_text(&url, xml_headers(), "profile XML").await?;
        parse_vanity_xml(&body)
    }

    async fn fetch_profile(&self, steam_id: &str) -> PrismResult<(String, Option<String>)> {
        let id_num = steam_id
            .parse::<u64>()
            .map_err(|_| PrismError::InvalidArgument(format!("invalid steam id `{steam_id}`")))?;
        let account_id = id_num.saturating_sub(STEAM_ACCOUNT_BASE);
        let profile_url = format!("{}/miniprofile/{account_id}/json", self.origin);
        if let Ok(body) = self
            .get_text(&profile_url, room_headers(steam_id, true), "miniprofile")
            .await
        {
            if let Ok(pair) = parse_miniprofile(&body, steam_id) {
                return Ok(pair);
            }
        }
        let watch_url = format!("{}/broadcast/watch/{steam_id}", self.origin);
        let html = self
            .get_text(&watch_url, room_headers(steam_id, false), "watch page")
            .await?;
        let name = parse_watch_broadcaster(&html, steam_id)?;
        Ok((name, None))
    }

    async fn fetch_mpd(&self, steam_id: &str) -> PrismResult<SteamBroadcastInfo> {
        let url = format!(
            "{}/broadcast/getbroadcastmpd/?broadcastid=0&steamid={steam_id}&viewertoken=0&sessionid=",
            self.origin
        );
        let body = self
            .get_text(&url, room_headers(steam_id, true), "getbroadcastmpd")
            .await?;
        parse_mpd_json(&body, steam_id)
    }

    async fn fetch_info(&self, steam_id: &str) -> PrismResult<SteamBroadcastInfo> {
        let url = format!(
            "{}/broadcast/getbroadcastinfo/?steamid={steam_id}&broadcastid=0&location=5",
            self.origin
        );
        let body = self
            .get_text(&url, room_headers(steam_id, true), "getbroadcastinfo")
            .await?;
        parse_info_json(&body, steam_id)
    }

    pub async fn fetch_popular(&self, page: u32) -> PrismResult<LiveRoomPage> {
        let p = page.max(1);
        let offset = (p - 1).saturating_mul(STEAM_PAGE_SIZE);
        let url = format!(
            "{}/apps/allcontenthome?l=english&browsefilter=trend&appHubSubSection=13&forceanon=1&p={p}&broadcastsoffset={offset}&numperpage={STEAM_PAGE_SIZE}",
            self.origin
        );
        let html = self
            .get_text(&url, directory_headers(), "allcontenthome")
            .await?;
        Ok(parse_directory_html(&html, p))
    }

    pub async fn search_rooms(&self, keyword: &str, page: u32) -> PrismResult<LiveRoomPage> {
        let raw = keyword.trim();
        if raw.is_empty() || page < 1 {
            return Ok(LiveRoomPage {
                rooms: Vec::new(),
                has_more: false,
            });
        }
        let steam_id = if is_steam_id(raw) {
            Some(raw.to_string())
        } else {
            SteamBroadcastSite.try_parse_url(raw)
        };
        let vanity = SteamBroadcastSite::vanity_from_url(raw);
        if steam_id.is_some() || vanity.is_some() {
            if page != 1 {
                return Ok(LiveRoomPage {
                    rooms: Vec::new(),
                    has_more: false,
                });
            }
            let target = match steam_id {
                Some(id) => id,
                None => match vanity {
                    Some(v) => match self.resolve_vanity(&v).await? {
                        Some(id) => id,
                        None => {
                            return Ok(LiveRoomPage {
                                rooms: Vec::new(),
                                has_more: false,
                            })
                        }
                    },
                    None => {
                        return Ok(LiveRoomPage {
                            rooms: Vec::new(),
                            has_more: false,
                        })
                    }
                },
            };
            return match self.fetch_room_detail(&target, None).await {
                Ok(room) => Ok(LiveRoomPage {
                    rooms: vec![room],
                    has_more: false,
                }),
                Err(PrismError::NotFound(_)) => Ok(LiveRoomPage {
                    rooms: Vec::new(),
                    has_more: false,
                }),
                Err(e) => Err(e),
            };
        }

        let needle = raw.to_ascii_lowercase();
        let dir = self.fetch_popular(page).await?;
        let filtered: Vec<RoomSnapshot> = dir
            .rooms
            .into_iter()
            .filter(|r| {
                r.room_id.contains(&needle)
                    || r.creator_name.to_ascii_lowercase().contains(&needle)
                    || r.title.to_ascii_lowercase().contains(&needle)
                    || r.tags
                        .iter()
                        .any(|t| t.to_ascii_lowercase().contains(&needle))
            })
            .collect();
        Ok(LiveRoomPage {
            rooms: filtered,
            has_more: dir.has_more,
        })
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let steam_id = SteamBroadcastSite.parse_room_id(room_id)?;
        let (name, avatar) = self.fetch_profile(&steam_id).await?;
        let mut info = self.fetch_mpd(&steam_id).await?;
        if !matches!(
            info.state,
            SteamState::Offline | SteamState::AccountRestricted
        ) {
            if let Ok(extra) = self.fetch_info(&steam_id).await {
                if !extra.title.is_empty() {
                    info.title = extra.title;
                }
                if !extra.game.is_empty() {
                    info.game = extra.game;
                }
                if extra.cover.is_some() {
                    info.cover = extra.cover;
                }
                if info.viewers.is_none() {
                    info.viewers = extra.viewers;
                }
            }
        }
        let mut metadata = BTreeMap::new();
        if let Some(av) = avatar {
            metadata.insert("avatar_url".to_string(), av);
        }
        if let Some(v) = info.viewers {
            metadata.insert("online_viewers".to_string(), v.to_string());
        }
        if let Some(r) = info.restriction {
            metadata.insert("restriction".to_string(), r.to_string());
        }
        if matches!(info.state, SteamState::Replay) {
            metadata.insert("is_replay".to_string(), "true".to_string());
        }
        Ok(RoomSnapshot {
            platform_id: "steambroadcast".to_string(),
            room_id: steam_id,
            title: info.title.clone(),
            creator_name: name,
            cover_url: info.cover,
            is_live: matches!(info.state, SteamState::Live | SteamState::Replay),
            domain: DomainClassifier::classify(&info.game, &[info.title]),
            aspect: AspectProfile::Landscape16x9,
            language: None,
            content_rating: ContentRating::General,
            tags: if info.game.is_empty() {
                Vec::new()
            } else {
                vec![info.game]
            },
            metadata,
        })
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let steam_id = SteamBroadcastSite.parse_room_id(room_id)?;
        let info = self.fetch_mpd(&steam_id).await?;
        match info.state {
            SteamState::Offline => {
                return Err(PrismError::StreamUnavailable(format!(
                    "steambroadcast {steam_id}: offline"
                )));
            }
            SteamState::AccountRestricted => {
                return Err(PrismError::StreamUnavailable(format!(
                    "steambroadcast {steam_id}: broadcaster account restricted"
                )));
            }
            SteamState::Unknown => {
                return Err(PrismError::StreamUnavailable(format!(
                    "steambroadcast {steam_id}: broadcast state unknown"
                )));
            }
            SteamState::Live | SteamState::Replay => {}
        }
        if info.restriction == Some("subscribers_only") {
            return Err(PrismError::StreamUnavailable(format!(
                "steambroadcast {steam_id}: subscribers only"
            )));
        }
        let master = info.master.ok_or_else(|| {
            PrismError::StreamUnavailable(format!(
                "steambroadcast {steam_id}: missing HLS master URL"
            ))
        })?;
        let m_headers = media_headers(&steam_id);
        let mut qualities = vec![PlayQuality {
            id: "auto".to_string(),
            label: "自适应 HLS".to_string(),
            sort_order: i32::MAX,
            codec: None,
        }];
        let mut lines = vec![PlayLine {
            line_id: "steamcontent".to_string(),
            url: master.to_string(),
            format: StreamFormat::Hls,
            codec: None,
            headers: m_headers.clone(),
            expires_at_ms: None,
        }];
        if let Ok(playlist) = self
            .get_text(
                master.as_str(),
                m_headers
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                "HLS master",
            )
            .await
        {
            if let Ok(variants) = parse_hls_master_variants(&playlist, master.as_str(), &m_headers)
            {
                for (q, l) in variants {
                    qualities.push(q);
                    lines.push(l);
                }
            }
        }
        let applied = quality_id
            .and_then(|wanted| {
                qualities
                    .iter()
                    .find(|q| q.id == wanted)
                    .map(|q| q.id.clone())
            })
            .unwrap_or_else(|| "auto".to_string());
        Ok(PlayResolution {
            platform_id: "steambroadcast".to_string(),
            room_id: steam_id,
            applied_quality_id: applied,
            qualities,
            lines,
        })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let steam_id = SteamBroadcastSite.parse_room_id(room_id)?;
        let info = self.fetch_mpd(&steam_id).await?;
        let broadcast_id = info
            .broadcast_id
            .or_else(|| {
                let prefix = format!("/broadcast/{steam_id}/");
                info.master.as_ref().and_then(|m| {
                    m.path()
                        .strip_prefix(&prefix)
                        .and_then(|s| s.split('/').next())
                        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                        .map(ToString::to_string)
                })
            })
            .ok_or_else(|| {
                PrismError::StreamUnavailable(format!(
                    "steambroadcast `{steam_id}` is offline or has no active broadcastid"
                ))
            })?;
        let info_url = format!(
            "{}/broadcast/getchatinfo/?steamid={steam_id}&broadcastid={broadcast_id}&viewertoken=0&sessionid=",
            self.origin
        );
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), STEAM_ORIGIN.to_string());
        h.insert(
            "referer".to_string(),
            format!("{STEAM_ORIGIN}/broadcast/watch/{steam_id}"),
        );
        h.insert("user-agent".to_string(), STEAM_UA.to_string());
        Ok(DanmakuEndpoint {
            platform_id: "steambroadcast".to_string(),
            room_id: broadcast_id,
            urls: vec![info_url],
            token: String::new(),
            uid: 0,
            buvid: steam_id,
            headers: h,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steam_urls_vanity_and_directory_html() {
        let site = SteamBroadcastSite;
        assert_eq!(
            site.try_parse_url("https://steamcommunity.com/broadcast/watch/76561198000000001"),
            Some("76561198000000001".to_string())
        );
        assert_eq!(
            site.try_parse_url("https://steamcommunity.com/profiles/76561198000000001"),
            Some("76561198000000001".to_string())
        );
        assert_eq!(
            SteamBroadcastSite::vanity_from_url("https://steamcommunity.com/id/gaben"),
            Some("gaben".to_string())
        );

        let html = r#"
        <div class="Broadcast_Card">
          <a href="https://steamcommunity.com/broadcast/watch/76561198000000001"></a>
          <div class="apphub_CardContentType">Live: Broadcast</div>
          <div class="apphub_CardContentTitle">Dota 2</div>
          <div class="apphub_CardContentAuthorName">PlayerOne</div>
          <div class="apphub_CardContentViewers">1,234 viewers</div>
        </div>
        <input type="hidden" name="p" value="2">
        <input type="hidden" name="broadcastsoffset" value="10">
        "#;
        let page = parse_directory_html(html, 1);
        assert_eq!(page.rooms.len(), 1);
        assert!(page.has_more);
        assert_eq!(page.rooms[0].title, "Live");
        assert_eq!(page.rooms[0].creator_name, "PlayerOne");
        assert_eq!(
            page.rooms[0]
                .metadata
                .get("online_viewers")
                .map(String::as_str),
            Some("1234")
        );
    }

    #[test]
    fn parses_mpd_states_and_validates_cdn_auth() {
        let mpd = r#"{"success":"ready","title":"Tourney","num_viewers":42,"hls_url":"https://cache6-lax1.steamcontent.com/broadcast/76561198000000001/12345/hls_manifest/0/cache6-lax1.steamcontent.com/master.m3u8?broadcast_origin=origin.steamserver.net","cdn_auth_url_parameters":"?token=abc"}"#;
        let info = parse_mpd_json(mpd, "76561198000000001").unwrap();
        assert_eq!(info.state, SteamState::Live);
        assert!(info.master.unwrap().as_str().contains("token=abc"));

        let bad_auth = r#"{"success":"ready","title":"Tourney","hls_url":"https://cache6-lax1.steamcontent.com/broadcast/76561198000000001/12345/hls_manifest/0/cache6-lax1.steamcontent.com/master.m3u8?broadcast_origin=origin.steamserver.net","cdn_auth_url_parameters":"broadcast_origin=evil.test"}"#;
        assert!(parse_mpd_json(bad_auth, "76561198000000001").is_err());

        let restricted = r#"{"success":"user_restricted","title":""}"#;
        let r = parse_mpd_json(restricted, "76561198000000001").unwrap();
        assert_eq!(r.state, SteamState::AccountRestricted);
    }
}
