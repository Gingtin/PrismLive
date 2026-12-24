//! TwitCasting adapter: `frontendapi.twitcasting.tv/top/category`, `streamserver.php`
//! (HLS high/medium/low + password/private restrictions), and comment endpoint.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::Value;

use crate::crypto::percent_encode_component;
use crate::{DomainClassifier, LiveSite};

pub const TC_ORIGIN: &str = "https://twitcasting.tv";
pub const TC_FRONT_API: &str = "https://frontendapi.twitcasting.tv";
pub const TC_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

fn headers(cookie: &str) -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), TC_UA.to_string());
    h.insert("referer".to_string(), format!("{TC_ORIGIN}/"));
    if !cookie.trim().is_empty() {
        h.insert("cookie".to_string(), cookie.trim().to_string());
    }
    h
}

fn media_headers(channel: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), TC_UA.to_string());
    h.insert("origin".to_string(), TC_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{TC_ORIGIN}/{channel}"));
    h
}

pub fn parse_streamserver_json(
    body: &str,
    channel: &str,
) -> PrismResult<(RoomSnapshot, Vec<(PlayQuality, PlayLine)>)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "twitcasting".to_string(),
        message: format!("streamserver invalid json: {e}"),
    })?;
    let movie = root.get("movie").unwrap_or(&Value::Null);
    let is_live = movie.get("live").and_then(Value::as_bool).unwrap_or(false);
    let is_secret = root.get("hls").is_none()
        && is_live
        && movie
            .get("is_private")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let mut metadata = BTreeMap::new();
    if let Some(mid) = movie.get("id").and_then(Value::as_i64) {
        metadata.insert("movie_id".to_string(), mid.to_string());
    }
    if is_secret {
        metadata.insert("restriction".to_string(), "private".to_string());
    }
    let m_hdrs = media_headers(channel);
    let mut tiers = Vec::new();
    if is_live {
        let streams_opt = root
            .get("tc-hls")
            .and_then(|t| t.get("streams"))
            .and_then(Value::as_object)
            .or_else(|| root.get("hls").and_then(Value::as_object));
        if let Some(hls) = streams_opt {
            for (key, label, sort) in [
                ("high", "HLS high", 3),
                ("medium", "HLS medium", 2),
                ("low", "HLS low", 1),
            ] {
                if let Some(u) = hls
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|s| s.starts_with("https://"))
                {
                    tiers.push((
                        PlayQuality {
                            id: key.to_string(),
                            label: label.to_string(),
                            sort_order: sort,
                            codec: None,
                        },
                        PlayLine {
                            line_id: key.to_string(),
                            url: u.to_string(),
                            format: StreamFormat::Hls,
                            codec: None,
                            headers: m_hdrs.clone(),
                            expires_at_ms: None,
                        },
                    ));
                }
            }
        }
    }
    let snap = RoomSnapshot {
        platform_id: "twitcasting".to_string(),
        room_id: channel.to_string(),
        title: String::new(),
        creator_name: channel.to_string(),
        cover_url: None,
        is_live,
        domain: DomainClassifier::classify("", &[]),
        aspect: AspectProfile::Auto,
        language: Some("ja".to_string()),
        content_rating: ContentRating::General,
        tags: vec![],
        metadata,
    };
    Ok((snap, tiers))
}

pub struct TwitcastingAdapter {
    client: Arc<StealthTlsClient>,
    origin_base: String,
    front_api: String,
}

impl TwitcastingAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            origin_base: TC_ORIGIN.to_string(),
            front_api: TC_FRONT_API.to_string(),
        }
    }

    async fn fetch_streamserver(
        &self,
        channel: &str,
        cookie: &str,
    ) -> PrismResult<(RoomSnapshot, Vec<(PlayQuality, PlayLine)>)> {
        let ch = TwitcastingSite.parse_room_id(channel)?;
        let url = format!(
            "{}/streamserver.php?target={}&mode=client&player=pc_web",
            self.origin_base,
            percent_encode_component(&ch)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(cookie),
                None,
                "twitcasting",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "twitcasting".to_string(),
            message: format!("streamserver invalid UTF-8: {e}"),
        })?;
        parse_streamserver_json(&text, &ch)
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        Ok(self
            .fetch_streamserver(room_id, cookie.unwrap_or(""))
            .await?
            .0)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let (snap, tiers) = self
            .fetch_streamserver(room_id, cookie.unwrap_or(""))
            .await?;
        if !snap.is_live || tiers.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "twitcasting channel `{}` is offline or password-protected",
                snap.room_id
            )));
        }
        let qualities: Vec<PlayQuality> = tiers.iter().map(|(q, _)| q.clone()).collect();
        let selected = quality_id
            .and_then(|qid| tiers.iter().find(|(q, _)| q.id == qid))
            .or_else(|| tiers.first());
        let (applied, lines) = match selected {
            Some((q, l)) => (q.id.clone(), vec![l.clone()]),
            None => (String::new(), vec![]),
        };
        Ok(PlayResolution {
            platform_id: "twitcasting".to_string(),
            room_id: snap.room_id,
            applied_quality_id: applied,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self) -> PrismResult<LiveRoomPage> {
        let url = format!("{}/top/category?id=&count=60", self.front_api);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(""),
                None,
                "twitcasting",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "twitcasting".to_string(),
            message: format!("top/category invalid json: {e}"),
        })?;
        let mut rooms = Vec::new();
        if let Some(movies) = root
            .get("movies")
            .or_else(|| root.get("data"))
            .and_then(Value::as_array)
        {
            for row in movies {
                let uid_from_url = row
                    .get("live_url")
                    .and_then(Value::as_str)
                    .and_then(|u| u.trim_start_matches('/').split('/').next())
                    .filter(|s| !s.is_empty());
                let Some(uid) = row
                    .get("user")
                    .and_then(|u| u.get("id"))
                    .or_else(|| row.get("broadcaster_id"))
                    .or_else(|| row.get("screen_id"))
                    .and_then(Value::as_str)
                    .or(uid_from_url)
                else {
                    continue;
                };
                let nick = row
                    .get("user_name")
                    .or_else(|| row.get("user").and_then(|u| u.get("name")))
                    .and_then(Value::as_str)
                    .unwrap_or(uid)
                    .to_string();
                let title = row
                    .get("telop")
                    .or_else(|| row.get("title"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&nick)
                    .to_string();
                rooms.push(RoomSnapshot {
                    platform_id: "twitcasting".to_string(),
                    room_id: uid.to_ascii_lowercase(),
                    title: title.clone(),
                    creator_name: nick,
                    cover_url: row
                        .get("thumbnail_url")
                        .or_else(|| row.get("thumbnail"))
                        .and_then(Value::as_str)
                        .filter(|s| s.starts_with("http"))
                        .map(ToString::to_string),
                    is_live: row.get("is_live").and_then(Value::as_bool).unwrap_or(true),
                    domain: DomainClassifier::classify("", &[title]),
                    aspect: AspectProfile::Auto,
                    language: Some("ja".to_string()),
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

    pub async fn search_rooms(&self, keyword: &str) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            return Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            });
        }
        let url = format!(
            "https://search.twitcasting.tv/search/text/{}?hl=en",
            percent_encode_component(trimmed)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(""),
                None,
                "twitcasting",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let html = String::from_utf8_lossy(&resp.body);
        let mut rooms = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for chunk in html.split("href=\"/").skip(1) {
            let candidate: String = chunk
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '-'))
                .collect();
            if candidate.len() >= 2
                && candidate.len() <= 40
                && !matches!(
                    candidate.as_str(),
                    "index"
                        | "search"
                        | "live"
                        | "signup"
                        | "css"
                        | "js"
                        | "img"
                        | "api"
                        | "tv"
                        | "favicon"
                )
                && seen.insert(candidate.to_ascii_lowercase())
            {
                let id = candidate.to_ascii_lowercase();
                rooms.push(RoomSnapshot {
                    platform_id: "twitcasting".to_string(),
                    room_id: id.clone(),
                    title: id.clone(),
                    creator_name: id,
                    cover_url: None,
                    is_live: true,
                    domain: DomainClassifier::classify("", &[]),
                    aspect: AspectProfile::Auto,
                    language: Some("ja".to_string()),
                    content_rating: ContentRating::General,
                    tags: vec![],
                    metadata: BTreeMap::new(),
                });
                if rooms.len() >= 20 {
                    break;
                }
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
        cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let (snap, _) = self
            .fetch_streamserver(room_id, cookie.unwrap_or(""))
            .await?;
        let movie_id = snap
            .metadata
            .get("movie_id")
            .cloned()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                PrismError::StreamUnavailable(format!(
                    "twitcasting channel `{}` has no active movie_id",
                    snap.room_id
                ))
            })?;
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), TC_ORIGIN.to_string());
        h.insert("user-agent".to_string(), "Mozilla/5.0".to_string());
        if let Some(ck) = cookie.map(str::trim).filter(|s| !s.is_empty()) {
            h.insert("cookie".to_string(), ck.to_string());
        }
        Ok(DanmakuEndpoint {
            platform_id: "twitcasting".to_string(),
            room_id: movie_id,
            urls: vec![format!("{}/eventpubsuburl.php", self.origin_base)],
            token: String::new(),
            uid: 0,
            buvid: String::new(),
            headers: h,
        })
    }
}

pub struct TwitcastingSite;

impl LiveSite for TwitcastingSite {
    fn platform_id(&self) -> &'static str {
        "twitcasting"
    }

    fn display_name(&self) -> &'static str {
        "TwitCasting"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "twitcasting.tv" && host != "www.twitcasting.tv" {
            return None;
        }
        let seg = parsed.path_segments()?.find(|s| !s.is_empty())?;
        Some(seg.to_ascii_lowercase())
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim().to_ascii_lowercase();
        if !trimmed.is_empty()
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-'))
        {
            return Ok(trimmed);
        }
        Err(PrismError::Parse {
            platform: "twitcasting".to_string(),
            message: format!("invalid twitcasting channel: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_twitcasting_streamserver_hls() {
        let json = r#"{"movie":{"id":777,"live":true},"hls":{"high":"https://twitcasting.tv/tc.livehls/v1/streams/777/hls/1.0/media.m3u8"}}"#;
        let (snap, tiers) = parse_streamserver_json(json, "tester").unwrap();
        assert!(snap.is_live);
        assert_eq!(tiers[0].1.format, StreamFormat::Hls);
    }
}
