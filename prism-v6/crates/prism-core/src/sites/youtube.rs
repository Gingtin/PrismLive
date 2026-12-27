use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use bytes::Bytes;
use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayResolution, PrismError,
    PrismResult, RoomSnapshot,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::{json, Value};

use crate::hls::parse_hls_master_variants;
use crate::{DomainClassifier, LiveSite};

pub const YOUTUBE_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
const FALLBACK_API_KEY: &str = "AIzaSyAO_FJ2SlqU8Q4STEHLGCilw_Y9_11qcW8";

/// Extracts the JSON object assigned to `ytInitialPlayerResponse` using a balanced-brace
/// scanner that respects JSON string literals and escapes (zero panic on truncated HTML).
pub fn extract_initial_player_response(html: &str) -> PrismResult<Value> {
    let marker = "ytInitialPlayerResponse";
    let pos = html.find(marker).ok_or_else(|| PrismError::Parse {
        platform: "youtube".to_string(),
        message: "ytInitialPlayerResponse not found in page HTML".to_string(),
    })?;
    let after = &html[pos + marker.len()..];
    let brace_offset = after.find('{').ok_or_else(|| PrismError::Parse {
        platform: "youtube".to_string(),
        message: "ytInitialPlayerResponse missing opening brace".to_string(),
    })?;
    let json_start = &after[brace_offset..];

    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let mut end_idx: Option<usize> = None;

    for (idx, ch) in json_start.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth = depth.saturating_add(1),
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    end_idx = Some(idx + ch.len_utf8());
                    break;
                }
            }
            _ => {}
        }
    }

    let end = end_idx.ok_or_else(|| PrismError::Parse {
        platform: "youtube".to_string(),
        message: "ytInitialPlayerResponse JSON is truncated".to_string(),
    })?;
    serde_json::from_str(&json_start[..end]).map_err(|e| PrismError::Parse {
        platform: "youtube".to_string(),
        message: format!("ytInitialPlayerResponse invalid json: {e}"),
    })
}

fn page_headers(cookie: &str) -> HashMap<String, String> {
    let mut headers = HashMap::new();
    headers.insert("user-agent".to_string(), YOUTUBE_USER_AGENT.to_string());
    headers.insert("accept-language".to_string(), "en-US,en;q=0.9".to_string());
    let ck = cookie.trim();
    if ck.is_empty() {
        headers.insert("cookie".to_string(), "SOCS=CAI".to_string());
    } else if ck.contains("SOCS=") {
        headers.insert("cookie".to_string(), ck.to_string());
    } else {
        headers.insert("cookie".to_string(), format!("{ck}; SOCS=CAI"));
    }
    headers
}

fn api_headers(cookie: &str, referer: &str) -> HashMap<String, String> {
    let mut headers = page_headers(cookie);
    headers.insert("accept".to_string(), "application/json".to_string());
    headers.insert("content-type".to_string(), "application/json".to_string());
    headers.insert("origin".to_string(), "https://www.youtube.com".to_string());
    headers.insert("referer".to_string(), referer.to_string());
    headers
}

fn extract_api_key(html: &str) -> String {
    let marker = "\"INNERTUBE_API_KEY\"";
    if let Some(pos) = html.find(marker) {
        let after = &html[pos + marker.len()..];
        if let Some(colon) = after.find(':') {
            let val_part = after[colon + 1..].trim_start();
            if let Some(rest) = val_part.strip_prefix('"') {
                if let Some(end) = rest.find('"') {
                    let key = &rest[..end];
                    if !key.is_empty() {
                        return key.to_string();
                    }
                }
            }
        }
    }
    FALLBACK_API_KEY.to_string()
}

fn playability_error(player: &Value) -> Option<String> {
    let ps = player.get("playabilityStatus")?;
    let status = ps.get("status").and_then(Value::as_str).unwrap_or("");
    if status.is_empty() || status.eq_ignore_ascii_case("OK") {
        return None;
    }
    let reason = ps
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if reason.is_empty() {
        Some(status.to_string())
    } else {
        Some(format!("{status}: {reason}"))
    }
}

fn media_headers() -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    headers.insert("user-agent".to_string(), YOUTUBE_USER_AGENT.to_string());
    headers.insert("origin".to_string(), "https://www.youtube.com".to_string());
    headers.insert(
        "referer".to_string(),
        "https://www.youtube.com/".to_string(),
    );
    headers
}

fn innertube_headers(cookie: &str, referer: &str, client_profile: &str) -> HashMap<String, String> {
    let mut headers = api_headers(cookie, referer);
    match client_profile {
        "ANDROID" => {
            headers.insert(
                "user-agent".to_string(),
                "com.google.android.youtube/20.10.38 (Linux; U; Android 14) gzip".to_string(),
            );
            headers.insert("x-youtube-client-name".to_string(), "3".to_string());
            headers.insert(
                "x-youtube-client-version".to_string(),
                "20.10.38".to_string(),
            );
        }
        "IOS" => {
            headers.insert(
                "user-agent".to_string(),
                "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X)"
                    .to_string(),
            );
            headers.insert("x-youtube-client-name".to_string(), "5".to_string());
            headers.insert(
                "x-youtube-client-version".to_string(),
                "20.10.4".to_string(),
            );
        }
        "TVHTML5" => {
            headers.insert(
                "user-agent".to_string(),
                "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/Version".to_string(),
            );
            headers.insert("x-youtube-client-name".to_string(), "85".to_string());
            headers.insert("x-youtube-client-version".to_string(), "2.0".to_string());
        }
        _ => {}
    }
    headers
}

fn innertube_client_payload(client_profile: &str) -> Value {
    match client_profile {
        "IOS" => json!({
            "clientName": "IOS",
            "clientVersion": "20.10.4",
            "deviceMake": "Apple",
            "deviceModel": "iPhone16,2",
            "osName": "iPhone",
            "osVersion": "18.3.2.22D82",
            "hl": "en",
            "gl": "US"
        }),
        "TVHTML5" => json!({
            "clientName": "TVHTML5_SIMPLY_EMBEDDED_PLAYER",
            "clientVersion": "2.0",
            "hl": "en",
            "gl": "US"
        }),
        _ => json!({
            "clientName": "ANDROID",
            "clientVersion": "20.10.38",
            "androidSdkVersion": 34,
            "osName": "Android",
            "osVersion": "14",
            "hl": "en",
            "gl": "US"
        }),
    }
}

fn validate_player_identity(player: &Value, expected_video_id: &str) -> Result<bool, String> {
    if let Some(status) = player
        .get("playabilityStatus")
        .and_then(|p| p.get("status"))
        .and_then(Value::as_str)
    {
        if !status.eq_ignore_ascii_case("OK") {
            let reason = player
                .get("playabilityStatus")
                .and_then(|p| p.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or("");
            return Err(if reason.is_empty() {
                status.to_string()
            } else {
                format!("{status}: {reason}")
            });
        }
    }
    let returned_id = player
        .get("videoDetails")
        .and_then(|d| d.get("videoId"))
        .and_then(Value::as_str);
    if let Some(rid) = returned_id {
        if rid != expected_video_id {
            return Err(format!(
                "videoId mismatch (expected {expected_video_id}, got {rid})"
            ));
        }
    } else {
        return Err("missing videoDetails.videoId".to_string());
    }
    let has_hls = player
        .get("streamingData")
        .and_then(|s| s.get("hlsManifestUrl"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    Ok(has_hls)
}

/// Async live adapter for YouTube (watch/live page HTML -> `ytInitialPlayerResponse` -> HLS master).
pub struct YouTubeAdapter {
    client: Arc<StealthTlsClient>,
    origin_base: String,
}

impl YouTubeAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self::with_base_url(client, "https://www.youtube.com")
    }

    pub fn with_base_url(client: Arc<StealthTlsClient>, origin_base: impl Into<String>) -> Self {
        Self {
            client,
            origin_base: origin_base.into().trim_end_matches('/').to_string(),
        }
    }

    fn room_page_url(&self, id: &str) -> String {
        if id.starts_with('@') {
            format!("{}/{id}/live", self.origin_base)
        } else if id.starts_with("UC") && id.len() >= 22 {
            format!("{}/channel/{id}/live", self.origin_base)
        } else {
            format!("{}/watch?v={id}", self.origin_base)
        }
    }

    async fn resolve_handle_video_id(&self, id: &str, cookie: &str) -> Option<String> {
        let target_url = if id.starts_with('@') {
            format!("https://www.youtube.com/{id}/live")
        } else if id.starts_with("UC") && id.len() >= 22 {
            format!("https://www.youtube.com/channel/{id}/live")
        } else {
            return Some(id.to_string());
        };
        let url = format!(
            "{}/youtubei/v1/navigation/resolve_url?prettyPrint=false",
            self.origin_base
        );
        let body = json!({
            "context": {
                "client": {
                    "clientName": "WEB",
                    "clientVersion": "2.20260925.01.00",
                    "hl": "en",
                    "gl": "US"
                }
            },
            "url": target_url
        });
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &url,
                &api_headers(cookie, "https://www.youtube.com/"),
                Some(Bytes::from(body.to_string())),
                "youtube",
                NetworkMode::ProxyRecommended,
            )
            .await
            .ok()?;
        let root: Value = serde_json::from_slice(&resp.body).ok()?;
        root.get("endpoint")
            .and_then(|e| e.get("watchEndpoint"))
            .and_then(|w| w.get("videoId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    }

    async fn fetch_innertube_player(
        &self,
        video_id: &str,
        api_key: &str,
        cookie: &str,
        client_profile: &str,
    ) -> PrismResult<Value> {
        let url = format!("{}/youtubei/v1/player?key={api_key}", self.origin_base);
        let client_obj = innertube_client_payload(client_profile);
        let body = json!({
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true,
            "context": {
                "client": client_obj,
                "user": { "lockedSafetyMode": false },
                "request": { "useSsl": true }
            }
        });
        let referer = format!("https://www.youtube.com/watch?v={video_id}");
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &url,
                &innertube_headers(cookie, &referer, client_profile),
                Some(Bytes::from(body.to_string())),
                "youtube",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "youtube".to_string(),
            message: format!("{client_profile} player invalid json: {e}"),
        })
    }

    async fn fetch_player_json(&self, room_id: &str, cookie: &str) -> PrismResult<(String, Value)> {
        let id = YouTubeSite.parse_room_id(room_id)?;
        let resolved_video_id = if id.starts_with('@') || (id.starts_with("UC") && id.len() >= 22) {
            self.resolve_handle_video_id(&id, cookie).await
        } else {
            Some(id.clone())
        };
        let url = match resolved_video_id {
            Some(ref vid) => format!("{}/watch?v={vid}", self.origin_base),
            None => self.room_page_url(&id),
        };
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &page_headers(cookie),
                None,
                "youtube",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let html = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "youtube".to_string(),
            message: format!("invalid UTF-8 page HTML: {e}"),
        })?;
        let api_key = extract_api_key(&html);
        let page_player = extract_initial_player_response(&html).ok();
        let has_hls = page_player
            .as_ref()
            .and_then(|p| p.get("streamingData"))
            .and_then(|s| s.get("hlsManifestUrl"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());

        if let Some(vid) = resolved_video_id {
            if !has_hls {
                let mut fallback_ok: Option<Value> = None;
                let mut last_err: Option<String> = None;
                for profile in ["ANDROID", "IOS", "TVHTML5"] {
                    if let Ok(candidate) = self
                        .fetch_innertube_player(&vid, &api_key, cookie, profile)
                        .await
                    {
                        match validate_player_identity(&candidate, &vid) {
                            Ok(true) => return Ok((id, candidate)),
                            Ok(false) => {
                                if fallback_ok.is_none() {
                                    fallback_ok = Some(candidate);
                                }
                            }
                            Err(err) => {
                                last_err = Some(err);
                            }
                        }
                    }
                }
                if let Some(ok_player) = fallback_ok {
                    return Ok((id, ok_player));
                }
                if page_player.is_none() {
                    if let Some(err) = last_err {
                        return Err(PrismError::Parse {
                            platform: "youtube".to_string(),
                            message: format!("player unavailable ({err})"),
                        });
                    }
                }
            }
        }

        let player = match page_player {
            Some(p) => p,
            None => {
                return Err(PrismError::Parse {
                    platform: "youtube".to_string(),
                    message: "ytInitialPlayerResponse not found in page HTML".to_string(),
                });
            }
        };
        Ok((id, player))
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let (_id, player) = self
            .fetch_player_json(room_id, cookie.unwrap_or(""))
            .await?;
        if player
            .get("videoDetails")
            .and_then(|d| d.get("videoId"))
            .is_none()
        {
            if let Some(err) = playability_error(&player) {
                return Err(PrismError::Parse {
                    platform: "youtube".to_string(),
                    message: format!("room unavailable ({err})"),
                });
            }
        }
        YouTubeSite::parse_room_json(&player.to_string())
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let ck = cookie.unwrap_or("");
        let (id, player) = self.fetch_player_json(room_id, ck).await?;
        let hls_url = player
            .get("streamingData")
            .and_then(|s| s.get("hlsManifestUrl"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                let reason =
                    playability_error(&player).unwrap_or_else(|| "room may be offline".to_string());
                PrismError::Parse {
                    platform: "youtube".to_string(),
                    message: format!("streamingData.hlsManifestUrl missing ({reason})"),
                }
            })?;
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                hls_url,
                &page_headers(ck),
                None,
                "youtube",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let playlist = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "youtube".to_string(),
            message: format!("HLS master invalid UTF-8: {e}"),
        })?;
        let m_headers = media_headers();
        let variants = parse_hls_master_variants(&playlist, hls_url, &m_headers)?;
        let qualities: Vec<_> = variants.iter().map(|(q, _)| q.clone()).collect();
        let selected = quality_id
            .and_then(|qid| variants.iter().find(|(q, _)| q.id == qid))
            .or_else(|| variants.first());
        let (applied_id, lines) = match selected {
            Some((q, l)) => (q.id.clone(), vec![l.clone()]),
            None => (String::new(), vec![]),
        };
        Ok(PlayResolution {
            platform_id: "youtube".to_string(),
            room_id: id,
            applied_quality_id: applied_id,
            qualities,
            lines,
        })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let id = YouTubeSite.parse_room_id(room_id)?;
        let ck = cookie.unwrap_or("");
        let video_id = if id.starts_with('@') || (id.starts_with("UC") && id.len() >= 22) {
            self.resolve_handle_video_id(&id, ck)
                .await
                .ok_or_else(|| PrismError::Parse {
                    platform: "youtube".to_string(),
                    message: format!("cannot resolve live videoId for `{id}`"),
                })?
        } else {
            id
        };
        let mut headers = BTreeMap::new();
        for (k, v) in api_headers(ck, "https://www.youtube.com/") {
            headers.insert(k, v);
        }
        Ok(DanmakuEndpoint {
            platform_id: "youtube".to_string(),
            room_id: video_id,
            urls: vec![format!(
                "{}/youtubei/v1/live_chat/get_live_chat?prettyPrint=false",
                self.origin_base
            )],
            token: String::new(),
            uid: 0,
            buvid: format!("{}/youtubei/v1/next?prettyPrint=false", self.origin_base),
            headers,
        })
    }

    pub async fn fetch_popular(&self) -> PrismResult<LiveRoomPage> {
        let url = format!("{}/youtubei/v1/browse?prettyPrint=false", self.origin_base);
        let body = json!({
            "context": {
                "client": {
                    "clientName": "WEB",
                    "clientVersion": "2.20260925.01.00",
                    "hl": "en",
                    "gl": "US"
                }
            },
            "browseId": "UC4R8DWoMoI7CAwX8_LjQHig"
        });
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &url,
                &api_headers("", "https://www.youtube.com/"),
                Some(Bytes::from(body.to_string())),
                "youtube",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "youtube".to_string(),
            message: format!("browse invalid UTF-8: {e}"),
        })?;
        parse_listing_json(&text)
    }

    pub async fn search_rooms(&self, keyword: &str) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            return Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            });
        }
        let url = format!("{}/youtubei/v1/search?prettyPrint=false", self.origin_base);
        let body = json!({
            "context": {
                "client": {
                    "clientName": "WEB",
                    "clientVersion": "2.20260925.01.00",
                    "hl": "en",
                    "gl": "US"
                }
            },
            "query": trimmed,
            "params": "EgJAAQ%3D%3D"
        });
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &url,
                &api_headers("", "https://www.youtube.com/"),
                Some(Bytes::from(body.to_string())),
                "youtube",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "youtube".to_string(),
            message: format!("search invalid UTF-8: {e}"),
        })?;
        parse_listing_json(&text)
    }
}

fn plain_text(val: Option<&Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    if let Some(s) = v.get("simpleText").and_then(Value::as_str) {
        return s.to_string();
    }
    if let Some(runs) = v.get("runs").and_then(Value::as_array) {
        let mut out = String::new();
        for run in runs {
            if let Some(t) = run.get("text").and_then(Value::as_str) {
                out.push_str(t);
            }
        }
        return out;
    }
    String::new()
}

fn collect_video_renderers<'a>(node: &'a Value, out: &mut Vec<&'a Value>, visited: &mut usize) {
    if *visited > 200_000 {
        return;
    }
    *visited += 1;
    match node {
        Value::Object(map) => {
            if let Some(vr) = map.get("videoRenderer") {
                out.push(vr);
            }
            for v in map.values() {
                collect_video_renderers(v, out, visited);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                collect_video_renderers(v, out, visited);
            }
        }
        _ => {}
    }
}

fn is_renderer_live(vr: &Value) -> bool {
    if vr.get("upcomingEventData").is_some() {
        return false;
    }
    if let Some(badges) = vr.get("badges").and_then(Value::as_array) {
        if badges.iter().any(|b| {
            b.get("metadataBadgeRenderer")
                .and_then(|m| m.get("style"))
                .and_then(Value::as_str)
                == Some("BADGE_STYLE_TYPE_LIVE_NOW")
        }) {
            return true;
        }
    }
    if let Some(overlays) = vr.get("thumbnailOverlays").and_then(Value::as_array) {
        if overlays.iter().any(|o| {
            o.get("thumbnailOverlayTimeStatusRenderer")
                .and_then(|m| m.get("style"))
                .and_then(Value::as_str)
                == Some("LIVE")
        }) {
            return true;
        }
    }
    plain_text(vr.get("viewCountText"))
        .to_ascii_lowercase()
        .contains("watching")
}

/// Parses YouTube InnerTube `browse` or `search` JSON into live room snapshots.
pub fn parse_listing_json(body: &str) -> PrismResult<LiveRoomPage> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "youtube".to_string(),
        message: format!("listing invalid json: {e}"),
    })?;
    let mut renderers = Vec::new();
    let mut visited = 0usize;
    collect_video_renderers(&root, &mut renderers, &mut visited);
    let mut seen = std::collections::HashSet::new();
    let mut rooms = Vec::new();
    for vr in renderers {
        if !is_renderer_live(vr) {
            continue;
        }
        let Some(video_id) = vr.get("videoId").and_then(Value::as_str) else {
            continue;
        };
        let owner_val = vr
            .get("ownerText")
            .or_else(|| vr.get("longBylineText"))
            .or_else(|| vr.get("shortBylineText"));
        let channel_id = owner_val
            .and_then(|o| o.get("runs"))
            .and_then(Value::as_array)
            .and_then(|runs| {
                runs.iter().find_map(|r| {
                    r.get("navigationEndpoint")
                        .and_then(|n| n.get("browseEndpoint"))
                        .and_then(|b| b.get("browseId"))
                        .and_then(Value::as_str)
                })
            })
            .unwrap_or(video_id);
        if !seen.insert(channel_id.to_string()) {
            continue;
        }
        let title = plain_text(vr.get("title"));
        let creator_name = plain_text(owner_val);
        let cover_url = vr
            .get("thumbnail")
            .and_then(|t| t.get("thumbnails"))
            .and_then(Value::as_array)
            .and_then(|a| a.last())
            .and_then(|t| t.get("url"))
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let mut metadata = BTreeMap::new();
        metadata.insert("video_id".to_string(), video_id.to_string());
        rooms.push(RoomSnapshot {
            platform_id: "youtube".to_string(),
            room_id: channel_id.to_string(),
            title: title.clone(),
            creator_name: if creator_name.is_empty() {
                channel_id.to_string()
            } else {
                creator_name
            },
            cover_url,
            is_live: true,
            domain: DomainClassifier::classify("", &[title]),
            aspect: AspectProfile::Landscape16x9,
            language: None,
            content_rating: ContentRating::General,
            tags: vec![],
            metadata,
        });
    }
    let has_more = !rooms.is_empty();
    Ok(LiveRoomPage { rooms, has_more })
}

pub struct YouTubeSite;

impl YouTubeSite {
    /// Normalizes a YouTube live player/video JSON payload (supports 24/7 slow-live,
    /// music concerts, travel walks, and vertical Shorts Live streams).
    pub fn parse_room_json(json_str: &str) -> PrismResult<RoomSnapshot> {
        let root: Value = serde_json::from_str(json_str).map_err(|e| PrismError::Parse {
            platform: "youtube".to_string(),
            message: format!("invalid json: {e}"),
        })?;

        let details = root.get("videoDetails").unwrap_or(&root);

        let room_id = details
            .get("videoId")
            .or_else(|| details.get("channelHandle"))
            .and_then(Value::as_str)
            .ok_or_else(|| PrismError::Parse {
                platform: "youtube".to_string(),
                message: "missing `videoId`/`channelHandle`".to_string(),
            })?
            .to_string();

        let title = details
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let creator_name = details
            .get("author")
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();

        let is_live = details
            .get("isLive")
            .or_else(|| details.get("isLiveNow"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let category = details
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("");

        let mut tags: Vec<String> = details
            .get("keywords")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if !title.is_empty() {
            tags.push(title.clone());
        }

        let domain = DomainClassifier::classify(category, &tags);

        let is_vertical = details
            .get("isVertical")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let aspect = if is_vertical {
            AspectProfile::Portrait9x16
        } else {
            AspectProfile::Landscape16x9
        };

        Ok(RoomSnapshot {
            platform_id: "youtube".to_string(),
            room_id,
            title,
            creator_name,
            cover_url: details
                .get("thumbnail")
                .and_then(|t| t.get("thumbnails"))
                .and_then(|arr| arr.get(0))
                .and_then(|t| t.get("url"))
                .and_then(Value::as_str)
                .map(ToString::to_string),
            is_live,
            domain,
            aspect,
            language: details
                .get("language")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            content_rating: ContentRating::General,
            tags: if category.is_empty() {
                vec![]
            } else {
                vec![category.to_string()]
            },
            metadata: BTreeMap::new(),
        })
    }
}

impl LiveSite for YouTubeSite {
    fn platform_id(&self) -> &'static str {
        "youtube"
    }

    fn display_name(&self) -> &'static str {
        "YouTube"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();

        if host == "youtu.be" {
            let id = parsed.path_segments()?.find(|s| !s.is_empty())?;
            return Some(id.to_string());
        }

        if host != "youtube.com" && !host.ends_with(".youtube.com") {
            return None;
        }

        // `/watch?v=<video_id>`
        for (k, v) in parsed.query_pairs() {
            if k == "v" && !v.is_empty() {
                return Some(v.into_owned());
            }
        }

        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["live", id, ..] | ["shorts", id, ..] => Some((*id).to_string()),
            [handle, ..] if handle.starts_with('@') => Some((*handle).to_string()),
            ["channel", id, ..] => Some((*id).to_string()),
            _ => None,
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
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '_' | '-' | '.'))
        {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "youtube".to_string(),
            message: format!("invalid youtube video/handle id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core_types::ContentDomain;

    #[test]
    fn parses_youtube_slow_live_scenic_cam() {
        let fixture = r#"{
            "videoDetails": {
                "videoId": "jfKfPfyJRdk",
                "title": "Shibuya Crossing 24/7 Live Cam",
                "author": "TokyoLiveCam",
                "isLive": true,
                "category": "Travel & Events",
                "keywords": ["live cam", "24/7", "shibuya"]
            }
        }"#;
        let snap = YouTubeSite::parse_room_json(fixture).unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.room_id, "jfKfPfyJRdk");
        assert_eq!(snap.domain, ContentDomain::TravelOutdoor);
    }

    #[test]
    fn extracts_initial_player_response_handling_nested_braces_and_escapes() {
        let html = r#"<script>var ytInitialPlayerResponse = {"videoDetails":{"videoId":"abc12345678","title":"Live {test} \"quoted\"","isLive":true}};</script>"#;
        let val = extract_initial_player_response(html).unwrap();
        assert_eq!(val["videoDetails"]["videoId"], "abc12345678");
        assert_eq!(val["videoDetails"]["title"], "Live {test} \"quoted\"");

        // Truncated HTML returns Err cleanly (zero panic)
        assert!(
            extract_initial_player_response("var ytInitialPlayerResponse = {\"a\": {").is_err()
        );
        assert!(extract_initial_player_response("<html>no player</html>").is_err());
    }

    #[test]
    fn validates_innertube_player_identity_and_playability() {
        let valid = json!({
            "playabilityStatus": { "status": "OK" },
            "videoDetails": { "videoId": "vid123" },
            "streamingData": { "hlsManifestUrl": "https://manifest.googlevideo.com/api/manifest/hls_variant/1.m3u8" }
        });
        assert_eq!(validate_player_identity(&valid, "vid123"), Ok(true));

        let mismatch = json!({
            "playabilityStatus": { "status": "OK" },
            "videoDetails": { "videoId": "other_vid" }
        });
        assert!(validate_player_identity(&mismatch, "vid123").is_err());

        let login_req = json!({
            "playabilityStatus": { "status": "LOGIN_REQUIRED", "reason": "Sign in to confirm" },
            "videoDetails": { "videoId": "vid123" }
        });
        let err = validate_player_identity(&login_req, "vid123").unwrap_err();
        assert!(err.contains("LOGIN_REQUIRED"));
    }

    #[test]
    fn builds_matching_innertube_headers_and_client_payloads() {
        let android_h = innertube_headers("", "https://www.youtube.com/watch?v=abc", "ANDROID");
        assert_eq!(android_h["x-youtube-client-name"], "3");
        assert_eq!(android_h["x-youtube-client-version"], "20.10.38");
        assert!(android_h["user-agent"].contains("com.google.android.youtube/20.10.38"));
        let android_p = innertube_client_payload("ANDROID");
        assert_eq!(android_p["clientName"], "ANDROID");
        assert_eq!(android_p["androidSdkVersion"], 34);
        assert!(android_p.get("platform").is_none());

        let ios_h = innertube_headers("", "https://www.youtube.com/watch?v=abc", "IOS");
        assert_eq!(ios_h["x-youtube-client-name"], "5");
        assert!(ios_h["user-agent"].contains("com.google.ios.youtube/20.10.4"));
        let ios_p = innertube_client_payload("IOS");
        assert_eq!(ios_p["deviceMake"], "Apple");
        assert_eq!(ios_p["osName"], "iPhone");

        let tv_h = innertube_headers("", "https://www.youtube.com/watch?v=abc", "TVHTML5");
        assert_eq!(tv_h["x-youtube-client-name"], "85");
        assert!(tv_h["user-agent"].contains("Cobalt"));
        let tv_p = innertube_client_payload("TVHTML5");
        assert_eq!(tv_p["clientName"], "TVHTML5_SIMPLY_EMBEDDED_PLAYER");
    }
}
