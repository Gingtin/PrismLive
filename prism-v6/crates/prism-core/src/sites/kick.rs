//! Kick adapter: `stream/livestreams/en`, `api/search`, `api/v2/channels/{slug}`,
//! IVS HLS master playlist variants, and Pusher chatroom endpoint metadata.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayResolution, PrismError,
    PrismResult, RoomSnapshot,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::Value;

use crate::crypto::percent_encode_component;
use crate::hls::parse_hls_master_variants;
use crate::{DomainClassifier, LiveSite};

pub const KICK_ORIGIN: &str = "https://kick.com";
pub const KICK_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
const RESERVED: &[&str] = &[
    "categories",
    "browse",
    "following",
    "search",
    "settings",
    "login",
    "register",
    "video",
    "clips",
    "about",
];

fn normalize_slug(raw: &str) -> Option<String> {
    let slug = raw.trim().to_ascii_lowercase();
    if slug.is_empty()
        || slug.len() > 64
        || RESERVED.contains(&slug.as_str())
        || !slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    Some(slug)
}

fn headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), KICK_UA.to_string());
    h.insert("accept".to_string(), "application/json".to_string());
    h.insert("referer".to_string(), format!("{KICK_ORIGIN}/"));
    h
}

fn media_headers(slug: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), KICK_UA.to_string());
    h.insert("origin".to_string(), KICK_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{KICK_ORIGIN}/{slug}"));
    h
}

fn parse_livestream_card(row: &Value) -> Option<RoomSnapshot> {
    let ch = row.get("channel")?;
    let slug = normalize_slug(ch.get("slug").and_then(Value::as_str)?)?;
    let nick = ch
        .get("user")
        .and_then(|u| u.get("username"))
        .and_then(Value::as_str)
        .unwrap_or(&slug)
        .to_string();
    let title = row
        .get("session_title")
        .and_then(Value::as_str)
        .unwrap_or(&nick)
        .to_string();
    let cat = row
        .get("categories")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|c| c.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let is_mature = row
        .get("is_mature")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cover_url = row
        .get("thumbnail")
        .and_then(|t| t.get("src").or_else(|| t.get("url")))
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("http"))
        .map(ToString::to_string);
    Some(RoomSnapshot {
        platform_id: "kick".to_string(),
        room_id: slug,
        title: title.clone(),
        creator_name: nick,
        cover_url,
        is_live: row.get("is_live").and_then(Value::as_bool).unwrap_or(true),
        domain: DomainClassifier::classify(cat, &[title]),
        aspect: AspectProfile::Landscape16x9,
        language: row
            .get("language")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        content_rating: if is_mature {
            ContentRating::Mature
        } else {
            ContentRating::General
        },
        tags: if cat.is_empty() {
            vec![]
        } else {
            vec![cat.to_string()]
        },
        metadata: BTreeMap::new(),
    })
}

pub fn parse_channel_json(
    body: &str,
    slug: &str,
) -> PrismResult<(RoomSnapshot, Option<String>, Option<i64>)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "kick".to_string(),
        message: format!("channel invalid json: {e}"),
    })?;
    let user = root.get("user").unwrap_or(&Value::Null);
    let banned = root
        .get("is_banned")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let stream = root.get("livestream").filter(|v| v.is_object());
    let is_live = !banned
        && stream
            .and_then(|s| s.get("is_live"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let is_mature = stream
        .and_then(|s| s.get("is_mature"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cat = stream
        .and_then(|s| s.get("categories"))
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|c| c.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let nick = user
        .get("username")
        .and_then(Value::as_str)
        .unwrap_or(slug)
        .to_string();
    let title = stream
        .and_then(|s| s.get("session_title"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let playback = if is_live {
        root.get("playback_url")
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("https://"))
            .map(ToString::to_string)
    } else {
        None
    };
    let chatroom_id = root
        .get("chatroom")
        .and_then(|c| c.get("id"))
        .and_then(Value::as_i64)
        .filter(|id| *id > 0);
    let mut metadata = BTreeMap::new();
    if banned {
        metadata.insert("restriction".to_string(), "banned".to_string());
    }
    if let Some(ch_id) = root.get("id").and_then(Value::as_i64).filter(|id| *id > 0) {
        metadata.insert("channel_id".to_string(), ch_id.to_string());
    }
    if let Some(cid) = chatroom_id {
        metadata.insert("chatroom_id".to_string(), cid.to_string());
    }
    Ok((
        RoomSnapshot {
            platform_id: "kick".to_string(),
            room_id: slug.to_string(),
            title: title.clone(),
            creator_name: nick,
            cover_url: stream
                .and_then(|s| s.get("thumbnail"))
                .and_then(|t| t.get("url").or_else(|| t.get("src")))
                .and_then(Value::as_str)
                .filter(|s| s.starts_with("http"))
                .map(ToString::to_string),
            is_live,
            domain: DomainClassifier::classify(cat, &[title]),
            aspect: AspectProfile::Landscape16x9,
            language: None,
            content_rating: if is_mature {
                ContentRating::Mature
            } else {
                ContentRating::General
            },
            tags: if cat.is_empty() {
                vec![]
            } else {
                vec![cat.to_string()]
            },
            metadata,
        },
        playback,
        chatroom_id,
    ))
}

pub struct KickAdapter {
    client: Arc<StealthTlsClient>,
    origin_base: String,
}

impl KickAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            origin_base: KICK_ORIGIN.to_string(),
        }
    }

    async fn fetch_channel(
        &self,
        slug: &str,
    ) -> PrismResult<(RoomSnapshot, Option<String>, Option<i64>)> {
        let normalized = KickSite.parse_room_id(slug)?;
        let url = format!("{}/api/v2/channels/{normalized}", self.origin_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "kick",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        if resp.status == 404 {
            return Err(PrismError::NotFound(format!(
                "kick channel `{normalized}` not found"
            )));
        }
        if resp.status == 403 {
            return Err(PrismError::SecurityPolicy(
                "kick API returned HTTP 403 (Cloudflare challenge)".to_string(),
            ));
        }
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "kick".to_string(),
            message: format!("channel invalid UTF-8: {e}"),
        })?;
        parse_channel_json(&text, &normalized)
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        Ok(self.fetch_channel(room_id).await?.0)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let (snap, master_opt, _) = self.fetch_channel(room_id).await?;
        let master = master_opt.ok_or_else(|| {
            PrismError::StreamUnavailable(format!(
                "kick channel `{}` is offline or has no playback URL",
                snap.room_id
            ))
        })?;
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &master,
                &headers(),
                None,
                "kick",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let playlist = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "kick".to_string(),
            message: format!("kick HLS invalid UTF-8: {e}"),
        })?;
        let variants =
            parse_hls_master_variants(&playlist, &master, &media_headers(&snap.room_id))?;
        let qualities: Vec<_> = variants.iter().map(|(q, _)| q.clone()).collect();
        let selected = quality_id
            .and_then(|qid| variants.iter().find(|(q, _)| q.id == qid))
            .or_else(|| variants.first());
        let (applied, lines) = match selected {
            Some((q, l)) => (q.id.clone(), vec![l.clone()]),
            None => (String::new(), vec![]),
        };
        Ok(PlayResolution {
            platform_id: "kick".to_string(),
            room_id: snap.room_id,
            applied_quality_id: applied,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self, page: u32) -> PrismResult<LiveRoomPage> {
        let url = format!(
            "{}/stream/livestreams/en?page={}&limit=20&sort=desc",
            self.origin_base,
            page.max(1)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "kick",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        if resp.status == 403 {
            return Err(PrismError::SecurityPolicy(
                "kick directory returned HTTP 403 (Cloudflare challenge)".to_string(),
            ));
        }
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "kick".to_string(),
            message: format!("livestreams invalid json: {e}"),
        })?;
        let rows = root
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = rows.iter().filter_map(parse_livestream_card).collect();
        let has_more = root.get("next_page_url").is_some_and(Value::is_string);
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn search_rooms(&self, keyword: &str) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            return Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            });
        }
        let url = format!(
            "{}/api/search?searched_word={}",
            self.origin_base,
            percent_encode_component(trimmed)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "kick",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        if resp.status == 403 {
            return Err(PrismError::SecurityPolicy(
                "kick search returned HTTP 403 (Cloudflare challenge)".to_string(),
            ));
        }
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "kick".to_string(),
            message: format!("search invalid json: {e}"),
        })?;
        let mut rooms = Vec::new();
        if let Some(chs) = root.get("channels").and_then(Value::as_array) {
            for ch in chs {
                let Some(slug) = ch
                    .get("slug")
                    .and_then(Value::as_str)
                    .and_then(normalize_slug)
                else {
                    continue;
                };
                let name = ch
                    .get("user")
                    .and_then(|u| u.get("username"))
                    .and_then(Value::as_str)
                    .unwrap_or(&slug)
                    .to_string();
                rooms.push(RoomSnapshot {
                    platform_id: "kick".to_string(),
                    room_id: slug,
                    title: name.clone(),
                    creator_name: name,
                    cover_url: ch
                        .get("user")
                        .and_then(|u| u.get("profile_pic"))
                        .and_then(Value::as_str)
                        .filter(|s| s.starts_with("http"))
                        .map(ToString::to_string),
                    is_live: ch
                        .get("livestream")
                        .and_then(|l| l.get("is_live"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    domain: DomainClassifier::classify("", &[]),
                    aspect: AspectProfile::Landscape16x9,
                    language: None,
                    content_rating: ContentRating::General,
                    tags: vec![],
                    metadata: BTreeMap::new(),
                });
            }
        }
        Ok(LiveRoomPage {
            rooms,
            has_more: false,
        })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let (snap, _, cid_opt) = self.fetch_channel(room_id).await?;
        let cid = cid_opt.ok_or_else(|| PrismError::Parse {
            platform: "kick".to_string(),
            message: format!("kick channel `{}` missing chatroom id", snap.room_id),
        })?;
        let channel_id = snap.metadata.get("channel_id").cloned().unwrap_or_default();
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), KICK_ORIGIN.to_string());
        h.insert("user-agent".to_string(), KICK_UA.to_string());
        Ok(DanmakuEndpoint {
            platform_id: "kick".to_string(),
            room_id: cid.to_string(),
            urls: vec![
                "wss://ws-us2.pusher.com/app/34bf7a0ff419a2a775b9?protocol=7&client=js&version=8.4.0&flash=false"
                    .to_string(),
            ],
            token: String::new(),
            uid: 0,
            buvid: channel_id,
            headers: h,
        })
    }
}

pub struct KickSite;

impl LiveSite for KickSite {
    fn platform_id(&self) -> &'static str {
        "kick"
    }

    fn display_name(&self) -> &'static str {
        "Kick"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "kick.com" && host != "www.kick.com" {
            return None;
        }
        let seg = parsed.path_segments()?.find(|s| !s.is_empty())?;
        normalize_slug(seg)
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        normalize_slug(input).ok_or_else(|| PrismError::Parse {
            platform: "kick".to_string(),
            message: format!("invalid kick slug: `{}`", input.trim()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kick_channel_and_mature_flag() {
        let json = r#"{
            "id": 100, "slug": "xqc", "is_banned": false,
            "user": {"username": "xQc"},
            "chatroom": {"id": 668},
            "playback_url": "https://fa723fc1b171.us-west-2.playback.live-video.net/api/video/v1/master.m3u8",
            "livestream": {"is_live": true, "is_mature": true, "session_title": "Variety"}
        }"#;
        let (snap, url, cid) = parse_channel_json(json, "xqc").unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.content_rating, ContentRating::Mature);
        assert!(url.is_some());
        assert_eq!(cid, Some(668));
    }
}
