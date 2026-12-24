//! Picarto adapter (supports both General and private-mode streams).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use bytes::Bytes;
use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayResolution, PrismError,
    PrismResult, RoomSnapshot,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::{json, Value};

use crate::crypto::percent_encode_component;
use crate::hls::parse_hls_master_variants;
use crate::{DomainClassifier, LiveSite};

pub const PICARTO_API_HOST: &str = "https://ptvintern.picarto.tv";
pub const PICARTO_ORIGIN: &str = "https://picarto.tv";
pub const PICARTO_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

const RESERVED: &[&str] = &[
    "explore",
    "search",
    "settings",
    "login",
    "signup",
    "register",
    "password",
    "terms",
    "privacy",
    "help",
    "about",
    "videos",
    "communities",
    "subscriptions",
    "following",
    "shop",
    "commissions",
];

fn headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), PICARTO_USER_AGENT.to_string());
    h.insert("origin".to_string(), PICARTO_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{PICARTO_ORIGIN}/"));
    h
}

fn media_headers() -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), PICARTO_USER_AGENT.to_string());
    h.insert("origin".to_string(), PICARTO_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{PICARTO_ORIGIN}/"));
    h
}

fn is_valid_channel_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 50
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !RESERVED.contains(&name.to_ascii_lowercase().as_str())
}

fn parse_card(row: &Value) -> Option<RoomSnapshot> {
    let name = row.get("name").and_then(Value::as_str)?.trim();
    if name.is_empty() {
        return None;
    }
    let title = row
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != "My Channel Title")
        .unwrap_or(name)
        .to_string();
    let is_live = row.get("online").and_then(Value::as_bool).unwrap_or(false);
    let is_adult = row.get("adult").and_then(Value::as_bool).unwrap_or(false);
    let is_private = row.get("private").and_then(Value::as_bool).unwrap_or(false);
    let cover_url = row
        .get("thumbnail_image")
        .or_else(|| row.get("avatar"))
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("http"))
        .map(ToString::to_string);
    let cat = row
        .get("categories")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|c| c.get("label"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut metadata = BTreeMap::new();
    if let Some(id) = row.get("id").and_then(Value::as_i64) {
        metadata.insert("channel_id".to_string(), id.to_string());
    }
    if is_private {
        metadata.insert("restriction".to_string(), "private".to_string());
    }
    Some(RoomSnapshot {
        platform_id: "picarto".to_string(),
        room_id: name.to_string(),
        title: title.clone(),
        creator_name: name.to_string(),
        cover_url,
        is_live,
        domain: DomainClassifier::classify(cat, &[title]),
        aspect: AspectProfile::Auto,
        language: None,
        content_rating: if is_adult {
            ContentRating::Nsfw
        } else {
            ContentRating::General
        },
        tags: if cat.is_empty() {
            vec![]
        } else {
            vec![cat.to_string()]
        },
        metadata,
    })
}

/// Parses Picarto `api/explore` JSON, keeping General and private-mode rows tagged.
pub fn parse_explore_json(body: &str, include_nsfw: bool) -> PrismResult<LiveRoomPage> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "picarto".to_string(),
        message: format!("explore invalid json: {e}"),
    })?;
    let rows = root
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| PrismError::Parse {
            platform: "picarto".to_string(),
            message: "explore missing data array".to_string(),
        })?;
    let cur = root
        .get("current_page")
        .and_then(Value::as_i64)
        .unwrap_or(1);
    let last = root.get("last_page").and_then(Value::as_i64).unwrap_or(1);
    let mut seen = HashSet::new();
    let mut rooms = Vec::new();
    for row in rows {
        let Some(snap) = parse_card(row) else {
            continue;
        };
        if !snap.is_live {
            continue;
        }
        if !include_nsfw && snap.content_rating == ContentRating::Nsfw {
            continue;
        }
        if seen.insert(snap.room_id.to_ascii_lowercase()) {
            rooms.push(snap);
        }
    }
    Ok(LiveRoomPage {
        rooms,
        has_more: cur < last,
    })
}

/// Parses Picarto `api/channel/detail/<name>` into `(RoomSnapshot, optional_master_hls_url, channel_id)`.
pub fn parse_detail_json(body: &str) -> PrismResult<(RoomSnapshot, Option<String>, u64)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "picarto".to_string(),
        message: format!("channel/detail invalid json: {e}"),
    })?;
    let ch = root
        .get("channel")
        .filter(|v| v.is_object())
        .ok_or_else(|| PrismError::Parse {
            platform: "picarto".to_string(),
            message: "channel not found".to_string(),
        })?;
    let snap = parse_card(ch).ok_or_else(|| PrismError::Parse {
        platform: "picarto".to_string(),
        message: "channel missing name".to_string(),
    })?;
    let channel_id = ch.get("id").and_then(Value::as_u64).unwrap_or(0);
    let mut master = None;
    if snap.is_live && snap.metadata.get("restriction").map(String::as_str) != Some("private") {
        let edge = root
            .get("getLoadBalancerUrl")
            .and_then(|l| l.get("origin"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let own_stream = root
            .get("getMultiStreams")
            .and_then(|m| m.get("streams"))
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|s| s.get("channelId").and_then(Value::as_u64) == Some(channel_id))
            });
        if !edge.is_empty() {
            if let Some(sname) = own_stream
                .and_then(|s| s.get("stream_name"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                master = Some(format!(
                    "https://{edge}.picarto.tv/stream/hls/{sname}/index.m3u8"
                ));
            }
        }
    }
    Ok((snap, master, channel_id))
}

/// Async live adapter for Picarto (supports both General and private-mode streams).
pub struct PicartoAdapter {
    client: Arc<StealthTlsClient>,
    api_base: String,
}

impl PicartoAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self::with_base_url(client, PICARTO_API_HOST)
    }

    pub fn with_base_url(client: Arc<StealthTlsClient>, api_base: impl Into<String>) -> Self {
        Self {
            client,
            api_base: api_base.into().trim_end_matches('/').to_string(),
        }
    }

    async fn get_detail(&self, room_id: &str) -> PrismResult<(RoomSnapshot, Option<String>, u64)> {
        let name = PicartoSite.parse_room_id(room_id)?;
        let url = format!(
            "{}/api/channel/detail/{}",
            self.api_base,
            percent_encode_component(&name)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "picarto",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "picarto".to_string(),
            message: format!("detail invalid UTF-8: {e}"),
        })?;
        parse_detail_json(&text)
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        Ok(self.get_detail(room_id).await?.0)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let (snap, master_opt, _) = self.get_detail(room_id).await?;
        let master_url = master_opt.ok_or_else(|| PrismError::Parse {
            platform: "picarto".to_string(),
            message: format!("channel `{}` offline or private", snap.room_id),
        })?;
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &master_url,
                &headers(),
                None,
                "picarto",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let playlist = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "picarto".to_string(),
            message: format!("hls invalid UTF-8: {e}"),
        })?;
        let m_headers = media_headers();
        let variants = parse_hls_master_variants(&playlist, &master_url, &m_headers)?;
        let qualities: Vec<_> = variants.iter().map(|(q, _)| q.clone()).collect();
        let selected = quality_id
            .and_then(|qid| variants.iter().find(|(q, _)| q.id == qid))
            .or_else(|| variants.first());
        let (applied_id, lines) = match selected {
            Some((q, l)) => (q.id.clone(), vec![l.clone()]),
            None => (String::new(), vec![]),
        };
        Ok(PlayResolution {
            platform_id: "picarto".to_string(),
            room_id: snap.room_id,
            applied_quality_id: applied_id,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self, page: u32, include_nsfw: bool) -> PrismResult<LiveRoomPage> {
        let p = page.max(1);
        let url_pub = format!(
            "{}/api/explore?first=30&page={p}&filter_params%5Badult%5D=false&order_by%5Bfield%5D=viewers&order_by%5Border%5D=DESC&type=stream",
            self.api_base
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url_pub,
                &headers(),
                None,
                "picarto",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "picarto".to_string(),
            message: format!("explore invalid UTF-8: {e}"),
        })?;
        let mut page_res = parse_explore_json(&text, include_nsfw)?;
        if include_nsfw {
            let url_nsfw = format!(
                "{}/api/explore?first=30&page={p}&filter_params%5Badult%5D=true&order_by%5Bfield%5D=viewers&order_by%5Border%5D=DESC&type=stream",
                self.api_base
            );
            if let Ok(r2) = self
                .client
                .send_request_full(
                    Method::GET,
                    &url_nsfw,
                    &headers(),
                    None,
                    "picarto",
                    NetworkMode::ProxyRecommended,
                )
                .await
            {
                if let Ok(t2) = String::from_utf8(r2.body.to_vec()) {
                    if let Ok(nsfw_res) = parse_explore_json(&t2, true) {
                        page_res.has_more = page_res.has_more || nsfw_res.has_more;
                        let mut seen: HashSet<String> = page_res
                            .rooms
                            .iter()
                            .map(|r| r.room_id.to_ascii_lowercase())
                            .collect();
                        for room in nsfw_res.rooms {
                            if seen.insert(room.room_id.to_ascii_lowercase()) {
                                page_res.rooms.push(room);
                            }
                        }
                    }
                }
            }
        }
        Ok(page_res)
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
            "{}/api/search?first=30&page={}&q={}&type=searchProfiles&tag_search=false",
            self.api_base,
            page.max(1),
            percent_encode_component(trimmed)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "picarto",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "picarto".to_string(),
            message: format!("search invalid json: {e}"),
        })?;
        let rows = root
            .get("searchProfiles")
            .and_then(|s| s.get("data"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = rows.iter().filter_map(parse_card).collect();
        let has_more = !rooms.is_empty();
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let (snap, _, channel_id) = self.get_detail(room_id).await?;
        let url = format!("{}/ptvapi", self.api_base);
        let payload = json!({
            "query": "query ($name: String) { generateJwtToken(channel_name: $name) { key } }",
            "variables": { "name": snap.room_id }
        });
        let mut h = headers();
        h.insert("content-type".to_string(), "application/json".to_string());
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &url,
                &h,
                Some(Bytes::from(payload.to_string())),
                "picarto",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "picarto".to_string(),
            message: format!("generateJwtToken invalid json: {e}"),
        })?;
        let jwt = root
            .get("data")
            .and_then(|d| d.get("generateJwtToken"))
            .and_then(|g| g.get("key"))
            .and_then(Value::as_str)
            .filter(|s| s.split('.').count() == 3)
            .ok_or_else(|| PrismError::Parse {
                platform: "picarto".to_string(),
                message: format!("no chat JWT for `{}`", snap.room_id),
            })?;
        Ok(DanmakuEndpoint {
            platform_id: "picarto".to_string(),
            room_id: snap.room_id,
            urls: vec![format!("wss://chat.picarto.tv/chat/token={jwt}")],
            token: jwt.to_string(),
            uid: channel_id,
            buvid: String::new(),
            headers: media_headers(),
        })
    }
}

pub struct PicartoSite;

impl LiveSite for PicartoSite {
    fn platform_id(&self) -> &'static str {
        "picarto"
    }

    fn display_name(&self) -> &'static str {
        "Picarto"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "picarto.tv" && host != "www.picarto.tv" {
            return None;
        }
        let seg = parsed.path_segments()?.find(|s| !s.is_empty())?;
        if is_valid_channel_name(seg) {
            Some(seg.to_string())
        } else {
            None
        }
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim();
        if is_valid_channel_name(trimmed) {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "picarto".to_string(),
            message: format!("invalid picarto channel name: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_adult_picarto_streams_as_nsfw() {
        let json = r#"{
            "current_page": 1,
            "last_page": 2,
            "data": [
                {"id": 1, "name": "ArtistA", "title": "Sketch", "online": true, "adult": false},
                {"id": 2, "name": "ArtistB", "title": "Mature Art", "online": true, "adult": true}
            ]
        }"#;
        let general = parse_explore_json(json, false).unwrap();
        assert_eq!(general.rooms.len(), 1);
        assert_eq!(general.rooms[0].room_id, "ArtistA");

        let with_nsfw = parse_explore_json(json, true).unwrap();
        assert_eq!(with_nsfw.rooms.len(), 2);
        assert_eq!(with_nsfw.rooms[1].content_rating, ContentRating::Nsfw);
    }
}
