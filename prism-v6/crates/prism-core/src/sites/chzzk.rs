//! CHZZK (치지직) adapter with Naver cookie injection for account-verified streams & chat.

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

pub const CHZZK_API_BASE: &str = "https://api.chzzk.naver.com";
pub const CHZZK_ORIGIN: &str = "https://chzzk.naver.com";
pub const CHZZK_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
const DEFAULT_CHAT_SERVERS: [&str; 5] = [
    "kr-ss1.chat.naver.com",
    "kr-ss2.chat.naver.com",
    "kr-ss3.chat.naver.com",
    "kr-ss4.chat.naver.com",
    "kr-ss5.chat.naver.com",
];

fn headers(cookie: &str) -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), CHZZK_USER_AGENT.to_string());
    h.insert(
        "accept".to_string(),
        "application/json, text/plain, */*".to_string(),
    );
    h.insert("origin".to_string(), CHZZK_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{CHZZK_ORIGIN}/"));
    if !cookie.trim().is_empty() {
        h.insert("cookie".to_string(), cookie.trim().to_string());
    }
    h
}

fn media_headers() -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), CHZZK_USER_AGENT.to_string());
    h.insert("referer".to_string(), format!("{CHZZK_ORIGIN}/"));
    h
}

fn is_channel_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_live_card(row: &Value) -> Option<RoomSnapshot> {
    let ch = row.get("channel")?;
    let id = ch.get("channelId").and_then(Value::as_str)?;
    let nick = ch
        .get("channelName")
        .and_then(Value::as_str)
        .unwrap_or(id)
        .to_string();
    let title = row
        .get("liveTitle")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&nick)
        .to_string();
    let is_adult = row.get("adult").and_then(Value::as_bool).unwrap_or(false);
    let area = row
        .get("liveCategoryValue")
        .or_else(|| row.get("liveCategory"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let cover_url = row
        .get("liveImageUrl")
        .or_else(|| row.get("defaultThumbnailImageUrl"))
        .and_then(Value::as_str)
        .map(|s| s.replace("{type}", "480"));
    Some(RoomSnapshot {
        platform_id: "chzzk".to_string(),
        room_id: id.to_ascii_lowercase(),
        title: title.clone(),
        creator_name: nick,
        cover_url,
        is_live: true,
        domain: DomainClassifier::classify(area, &[title]),
        aspect: AspectProfile::Landscape16x9,
        language: Some("ko".to_string()),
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
        metadata: BTreeMap::new(),
    })
}

/// Parses CHZZK `live-detail` JSON into `(RoomSnapshot, hls_masters, chat_channel_id)`.
pub fn parse_live_detail_json(
    body: &str,
    channel_id: &str,
) -> PrismResult<(RoomSnapshot, Vec<String>, Option<String>)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "chzzk".to_string(),
        message: format!("live-detail invalid json: {e}"),
    })?;
    let content = root
        .get("content")
        .filter(|v| v.is_object())
        .ok_or_else(|| PrismError::Parse {
            platform: "chzzk".to_string(),
            message: format!("live-detail missing content for `{channel_id}`"),
        })?;
    let is_live = content.get("status").and_then(Value::as_str) == Some("OPEN");
    let is_adult = content
        .get("adult")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let ch = content.get("channel");
    let nick = ch
        .and_then(|c| c.get("channelName"))
        .and_then(Value::as_str)
        .unwrap_or(channel_id)
        .to_string();
    let title = content
        .get("liveTitle")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&nick)
        .to_string();
    let area = content
        .get("liveCategoryValue")
        .or_else(|| content.get("liveCategory"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let chat_cid = content
        .get("chatChannelId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let mut masters = Vec::new();
    if is_live {
        if let Some(raw_pb) = content.get("livePlaybackJson").and_then(Value::as_str) {
            if let Ok(pb) = serde_json::from_str::<Value>(raw_pb) {
                if let Some(arr) = pb.get("media").and_then(Value::as_array) {
                    for item in arr {
                        let proto = item.get("protocol").and_then(Value::as_str).unwrap_or("");
                        let mid = item.get("mediaId").and_then(Value::as_str).unwrap_or("");
                        if proto == "HLS" && (mid == "HLS" || mid == "LLHLS") {
                            if let Some(path) = item.get("path").and_then(Value::as_str) {
                                if path.starts_with("https://") {
                                    masters.push(path.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let mut metadata = BTreeMap::new();
    if let Some(ref c) = chat_cid {
        metadata.insert("chat_channel_id".to_string(), c.clone());
    }
    if is_adult && masters.is_empty() && is_live {
        metadata.insert("restriction".to_string(), "adult_needs_cookie".to_string());
    }
    let snap = RoomSnapshot {
        platform_id: "chzzk".to_string(),
        room_id: channel_id.to_ascii_lowercase(),
        title: title.clone(),
        creator_name: nick,
        cover_url: content
            .get("liveImageUrl")
            .and_then(Value::as_str)
            .map(|s| s.replace("{type}", "480")),
        is_live,
        domain: DomainClassifier::classify(area, &[title]),
        aspect: AspectProfile::Landscape16x9,
        language: Some("ko".to_string()),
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
    Ok((snap, masters, chat_cid))
}

/// Async live adapter for CHZZK (with Naver Cookie support for private-mode streams & chat).
pub struct ChzzkAdapter {
    client: Arc<StealthTlsClient>,
    api_base: String,
}

impl ChzzkAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self::with_base_url(client, CHZZK_API_BASE)
    }

    pub fn with_base_url(client: Arc<StealthTlsClient>, api_base: impl Into<String>) -> Self {
        Self {
            client,
            api_base: api_base.into().trim_end_matches('/').to_string(),
        }
    }

    async fn fetch_detail_raw(
        &self,
        room_id: &str,
        cookie: &str,
    ) -> PrismResult<(RoomSnapshot, Vec<String>, Option<String>)> {
        let id = ChzzkSite.parse_room_id(room_id)?;
        let url = format!("{}/service/v3.1/channels/{id}/live-detail", self.api_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(cookie),
                None,
                "chzzk",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "chzzk".to_string(),
            message: format!("live-detail invalid UTF-8: {e}"),
        })?;
        parse_live_detail_json(&text, &id)
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        Ok(self
            .fetch_detail_raw(room_id, cookie.unwrap_or(""))
            .await?
            .0)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let ck = cookie.unwrap_or("");
        let (snap, masters, _) = self.fetch_detail_raw(room_id, ck).await?;
        let master_url = masters.first().ok_or_else(|| {
            if snap.content_rating == ContentRating::Nsfw && snap.is_live {
                PrismError::NeedsLogin(
                    "private-mode live requires verified Naver Cookie (NID_AUT/NID_SES)"
                        .to_string(),
                )
            } else {
                PrismError::Parse {
                    platform: "chzzk".to_string(),
                    message: format!("no playable HLS master for `{}`", snap.room_id),
                }
            }
        })?;
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                master_url,
                &headers(ck),
                None,
                "chzzk",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let playlist = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "chzzk".to_string(),
            message: format!("hls invalid UTF-8: {e}"),
        })?;
        let m_headers = media_headers();
        let variants = parse_hls_master_variants(&playlist, master_url, &m_headers)?;
        let qualities: Vec<_> = variants.iter().map(|(q, _)| q.clone()).collect();
        let selected = quality_id
            .and_then(|qid| variants.iter().find(|(q, _)| q.id == qid))
            .or_else(|| variants.first());
        let (applied_id, lines) = match selected {
            Some((q, l)) => (q.id.clone(), vec![l.clone()]),
            None => (String::new(), vec![]),
        };
        Ok(PlayResolution {
            platform_id: "chzzk".to_string(),
            room_id: snap.room_id,
            applied_quality_id: applied_id,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self, include_nsfw: bool) -> PrismResult<LiveRoomPage> {
        let url = format!("{}/service/v1/lives?size=30", self.api_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(""),
                None,
                "chzzk",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "chzzk".to_string(),
            message: format!("lives invalid json: {e}"),
        })?;
        let rows = root
            .get("content")
            .and_then(|c| c.get("data"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = rows
            .iter()
            .filter_map(parse_live_card)
            .filter(|r| include_nsfw || r.content_rating != ContentRating::Nsfw)
            .collect();
        let has_more = root
            .get("content")
            .and_then(|c| c.get("page"))
            .and_then(|p| p.get("next"))
            .is_some_and(Value::is_object);
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn search_rooms(&self, keyword: &str, page: u32) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            return Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            });
        }
        let offset = (page.max(1) - 1) * 20;
        let url = format!(
            "{}/service/v1/search/channels?keyword={}&offset={offset}&size=20",
            self.api_base,
            percent_encode_component(trimmed)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(""),
                None,
                "chzzk",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "chzzk".to_string(),
            message: format!("search invalid json: {e}"),
        })?;
        let rows = root
            .get("content")
            .and_then(|c| c.get("data"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut rooms = Vec::new();
        for item in rows {
            let Some(ch) = item.get("channel") else {
                continue;
            };
            let Some(id) = ch.get("channelId").and_then(Value::as_str) else {
                continue;
            };
            let name = ch
                .get("channelName")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_string();
            let is_live = ch.get("openLive").and_then(Value::as_bool).unwrap_or(false);
            let cover_url = ch
                .get("channelImageUrl")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            rooms.push(RoomSnapshot {
                platform_id: "chzzk".to_string(),
                room_id: id.to_ascii_lowercase(),
                title: name.clone(),
                creator_name: name,
                cover_url,
                is_live,
                domain: DomainClassifier::classify("", &[]),
                aspect: AspectProfile::Landscape16x9,
                language: Some("ko".to_string()),
                content_rating: ContentRating::General,
                tags: vec![],
                metadata: BTreeMap::new(),
            });
        }
        let has_more = !rooms.is_empty();
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let ck = cookie.unwrap_or("");
        let (snap, _, chat_cid_opt) = self.fetch_detail_raw(room_id, ck).await?;
        let chat_cid = chat_cid_opt.ok_or_else(|| PrismError::Parse {
            platform: "chzzk".to_string(),
            message: format!(
                "no chatChannelId for `{}` (may be offline, geo-locked, or require account Cookie)",
                snap.room_id
            ),
        })?;
        let tok_url = format!(
            "https://comm-api.game.naver.com/nng_main/v1/chats/access-token?channelId={}&chatType=STREAMING",
            percent_encode_component(&chat_cid)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &tok_url,
                &headers(ck),
                None,
                "chzzk",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let tok_root: Value =
            serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
                platform: "chzzk".to_string(),
                message: format!("access-token invalid json: {e}"),
            })?;
        let token = tok_root
            .get("content")
            .and_then(|c| c.get("accessToken"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| PrismError::Parse {
                platform: "chzzk".to_string(),
                message: "missing CHZZK chat accessToken".to_string(),
            })?
            .to_string();
        let urls: Vec<String> = DEFAULT_CHAT_SERVERS
            .iter()
            .map(|h| format!("wss://{h}/chat"))
            .collect();
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), CHZZK_ORIGIN.to_string());
        h.insert("user-agent".to_string(), CHZZK_USER_AGENT.to_string());
        Ok(DanmakuEndpoint {
            platform_id: "chzzk".to_string(),
            room_id: chat_cid,
            urls,
            token,
            uid: 0,
            buvid: snap.room_id,
            headers: h,
        })
    }
}

pub struct ChzzkSite;

impl LiveSite for ChzzkSite {
    fn platform_id(&self) -> &'static str {
        "chzzk"
    }

    fn display_name(&self) -> &'static str {
        "CHZZK"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "chzzk.naver.com" {
            return None;
        }
        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["live", id, ..] if is_channel_id(id) => Some(id.to_ascii_lowercase()),
            [id, ..] if is_channel_id(id) => Some(id.to_ascii_lowercase()),
            _ => None,
        }
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim().to_ascii_lowercase();
        if is_channel_id(&trimmed) {
            return Ok(trimmed);
        }
        Err(PrismError::Parse {
            platform: "chzzk".to_string(),
            message: format!("invalid chzzk channel id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chzzk_adult_room_and_hls_master() {
        let id = "0123456789abcdef0123456789abcdef";
        let pb = r#"{"media":[{"protocol":"HLS","mediaId":"LLHLS","path":"https://livecloud.akamaized.net/llhls.m3u8"}]}"#;
        let json = serde_json::json!({
            "code": 200,
            "content": {
                "status": "OPEN",
                "adult": true,
                "liveTitle": "Late Stream",
                "liveCategoryValue": "Talk",
                "chatChannelId": "N2l_uf",
                "channel": {"channelId": id, "channelName": "Streamer"},
                "livePlaybackJson": pb
            }
        });
        let (snap, masters, chat_id) = parse_live_detail_json(&json.to_string(), id).unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.content_rating, ContentRating::Nsfw);
        assert_eq!(masters.len(), 1);
        assert_eq!(chat_id.as_deref(), Some("N2l_uf"));
    }
}
