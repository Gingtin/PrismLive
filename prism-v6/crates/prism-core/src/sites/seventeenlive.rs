//! 17LIVE adapter: `api-dsa.17app.co/api/v1/sections`, `/api/v1/liveStreams/search`,
//! and `/api/v1/lives/{id}` (HLS/FLV multi-CDN pull URLs).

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

pub const SEVENTEEN_API_BASE: &str = "https://api-dsa.17app.co";
pub const SEVENTEEN_ORIGIN: &str = "https://17.live";
pub const SEVENTEEN_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

fn headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), SEVENTEEN_UA.to_string());
    h.insert("origin".to_string(), SEVENTEEN_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{SEVENTEEN_ORIGIN}/"));
    h
}

fn media_headers(room_id: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), SEVENTEEN_UA.to_string());
    h.insert("origin".to_string(), SEVENTEEN_ORIGIN.to_string());
    h.insert(
        "referer".to_string(),
        format!("{SEVENTEEN_ORIGIN}/en/live/{room_id}"),
    );
    h
}

fn cdn_img(v: Option<&Value>) -> Option<String> {
    let raw = v.and_then(Value::as_str)?.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.starts_with("http") {
        Some(raw.to_string())
    } else if raw.starts_with('/') {
        Some(format!("https://cdn.17app.co{raw}"))
    } else {
        Some(format!("https://cdn.17app.co/{raw}"))
    }
}

type ParsedSeventeenLive = (RoomSnapshot, Vec<(PlayQuality, Vec<PlayLine>)>);

pub fn parse_live_json(body: &str, room_id: &str) -> PrismResult<ParsedSeventeenLive> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "seventeenlive".to_string(),
        message: format!("lives/{room_id} invalid json: {e}"),
    })?;
    let status = root.get("status").and_then(Value::as_i64).unwrap_or(0);
    let is_live = status == 2;
    let user = root.get("userInfo").unwrap_or(&Value::Null);
    let nick = user
        .get("displayName")
        .or_else(|| user.get("name"))
        .and_then(Value::as_str)
        .unwrap_or(room_id)
        .to_string();
    let title = root
        .get("caption")
        .and_then(Value::as_str)
        .unwrap_or(&nick)
        .to_string();
    let mut lines = Vec::new();
    let m_hdrs = media_headers(room_id);
    if is_live {
        if let Some(rtmp) = root.get("rtmpUrls").and_then(Value::as_array) {
            for r in rtmp {
                for key in ["url", "urlWeb"] {
                    if let Some(u) = r
                        .get(key)
                        .and_then(Value::as_str)
                        .filter(|s| s.starts_with("http"))
                    {
                        let fmt = if u.contains(".m3u8") {
                            StreamFormat::Hls
                        } else {
                            StreamFormat::Flv
                        };
                        if lines.iter().all(|l: &PlayLine| l.url != u) {
                            lines.push(PlayLine {
                                line_id: key.to_string(),
                                url: u.to_string(),
                                format: fmt,
                                codec: None,
                                headers: m_hdrs.clone(),
                                expires_at_ms: None,
                            });
                        }
                    }
                }
            }
        }
    }
    let tiers = if lines.is_empty() {
        vec![]
    } else {
        vec![(
            PlayQuality {
                id: "standard".to_string(),
                label: "原画".to_string(),
                sort_order: 100,
                codec: None,
            },
            lines,
        )]
    };
    let snap = RoomSnapshot {
        platform_id: "seventeenlive".to_string(),
        room_id: room_id.to_string(),
        title: title.clone(),
        creator_name: nick,
        cover_url: cdn_img(root.get("coverPhoto")),
        is_live,
        domain: DomainClassifier::classify("", &[title]),
        aspect: AspectProfile::Portrait9x16,
        language: None,
        content_rating: ContentRating::General,
        tags: vec![],
        metadata: BTreeMap::new(),
    };
    Ok((snap, tiers))
}

pub struct SeventeenLiveAdapter {
    client: Arc<StealthTlsClient>,
    api_base: String,
}

impl SeventeenLiveAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            api_base: SEVENTEEN_API_BASE.to_string(),
        }
    }

    async fn fetch_live_raw(
        &self,
        room_id: &str,
    ) -> PrismResult<(RoomSnapshot, Vec<(PlayQuality, Vec<PlayLine>)>)> {
        let id = SeventeenLiveSite.parse_room_id(room_id)?;
        let url = format!("{}/api/v1/lives/{id}", self.api_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "seventeenlive",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        if resp.status == 404 {
            return Err(PrismError::NotFound(format!(
                "17live room `{id}` not found"
            )));
        }
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "seventeenlive".to_string(),
            message: format!("lives invalid UTF-8: {e}"),
        })?;
        parse_live_json(&text, &id)
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        Ok(self.fetch_live_raw(room_id).await?.0)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let (snap, tiers) = self.fetch_live_raw(room_id).await?;
        if tiers.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "17live room `{}` is offline or locked",
                snap.room_id
            )));
        }
        let qualities: Vec<PlayQuality> = tiers.iter().map(|(q, _)| q.clone()).collect();
        let wanted = quality_id.map(str::trim).filter(|s| !s.is_empty());
        let selected_idx = wanted
            .and_then(|qid| {
                tiers
                    .iter()
                    .position(|(q, _)| q.id.eq_ignore_ascii_case(qid))
            })
            .unwrap_or(0);
        let (applied_q, lines) = tiers.into_iter().nth(selected_idx).ok_or_else(|| {
            PrismError::StreamUnavailable("17live stream tier missing".to_string())
        })?;
        Ok(PlayResolution {
            platform_id: "seventeenlive".to_string(),
            room_id: snap.room_id,
            applied_quality_id: applied_q.id,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self) -> PrismResult<LiveRoomPage> {
        let url = format!("{}/api/v1/sections?region=JP&count=20", self.api_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "seventeenlive",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "seventeenlive".to_string(),
            message: format!("sections invalid json: {e}"),
        })?;
        let mut rooms = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if let Some(secs) = root
            .get("sections")
            .or_else(|| root.get("data").and_then(|d| d.get("sections").or(Some(d))))
            .and_then(Value::as_array)
        {
            for sec in secs {
                let sec_id = sec.get("id").and_then(Value::as_str).unwrap_or("");
                if matches!(sec_id, "TopBanner" | "ArchiveVideo" | "Vod") {
                    continue;
                }
                let entries = sec
                    .get("grids")
                    .or_else(|| sec.get("items"))
                    .and_then(Value::as_array);
                if let Some(items) = entries {
                    for raw_it in items {
                        let it = raw_it.get("stream").unwrap_or(raw_it);
                        let Some(rid) = it
                            .get("liveStreamID")
                            .or_else(|| it.get("liveStreamId"))
                            .and_then(|v| {
                                v.as_str()
                                    .map(ToString::to_string)
                                    .or_else(|| v.as_i64().map(|n| n.to_string()))
                            })
                        else {
                            continue;
                        };
                        if !seen.insert(rid.clone()) {
                            continue;
                        }
                        let nick = it
                            .get("userInfo")
                            .and_then(|u| u.get("displayName"))
                            .and_then(Value::as_str)
                            .unwrap_or(&rid)
                            .to_string();
                        let title = it
                            .get("caption")
                            .and_then(Value::as_str)
                            .unwrap_or(&nick)
                            .to_string();
                        rooms.push(RoomSnapshot {
                            platform_id: "seventeenlive".to_string(),
                            room_id: rid,
                            title: title.clone(),
                            creator_name: nick,
                            cover_url: cdn_img(
                                it.get("coverPhoto").or_else(|| it.get("thumbnail")),
                            ),
                            is_live: it.get("status").and_then(Value::as_i64).unwrap_or(2) == 2,
                            domain: DomainClassifier::classify("", &[title]),
                            aspect: AspectProfile::Portrait9x16,
                            language: Some("ja".to_string()),
                            content_rating: ContentRating::General,
                            tags: vec![],
                            metadata: BTreeMap::new(),
                        });
                    }
                }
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
            "{}/api/v1/liveStreams/search?query={}",
            self.api_base,
            percent_encode_component(trimmed)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "seventeenlive",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "seventeenlive".to_string(),
            message: format!("search invalid json: {e}"),
        })?;
        let rows = root
            .as_array()
            .or_else(|| root.get("data").and_then(Value::as_array))
            .cloned()
            .unwrap_or_default();
        let mut rooms = Vec::new();
        for it in rows {
            let Some(rid) = it
                .get("liveStreamID")
                .or_else(|| it.get("liveStreamId"))
                .and_then(|v| {
                    v.as_str()
                        .map(ToString::to_string)
                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                })
            else {
                continue;
            };
            let nick = it
                .get("userInfo")
                .and_then(|u| u.get("displayName"))
                .and_then(Value::as_str)
                .unwrap_or(&rid)
                .to_string();
            rooms.push(RoomSnapshot {
                platform_id: "seventeenlive".to_string(),
                room_id: rid,
                title: nick.clone(),
                creator_name: nick,
                cover_url: cdn_img(it.get("coverPhoto")),
                is_live: true,
                domain: DomainClassifier::classify("", &[]),
                aspect: AspectProfile::Portrait9x16,
                language: None,
                content_rating: ContentRating::General,
                tags: vec![],
                metadata: BTreeMap::new(),
            });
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
        let id = SeventeenLiveSite.parse_room_id(room_id)?;
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), SEVENTEEN_ORIGIN.to_string());
        h.insert("referer".to_string(), format!("{SEVENTEEN_ORIGIN}/"));
        h.insert("user-agent".to_string(), SEVENTEEN_UA.to_string());
        Ok(DanmakuEndpoint {
            platform_id: "seventeenlive".to_string(),
            room_id: id,
            urls: vec![
                "wss://17media.realtime.ably.net/?format=json&heartbeats=true&v=3".to_string(),
            ],
            token: String::new(),
            uid: 0,
            buvid: String::new(),
            headers: h,
        })
    }
}

pub struct SeventeenLiveSite;

impl LiveSite for SeventeenLiveSite {
    fn platform_id(&self) -> &'static str {
        "seventeenlive"
    }

    fn display_name(&self) -> &'static str {
        "17LIVE"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "17.live" && host != "www.17.live" {
            return None;
        }
        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            [_, "live", id, ..] | ["live", id, ..] if !id.is_empty() => Some((*id).to_string()),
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
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "seventeenlive".to_string(),
            message: format!("invalid 17live room id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_17live_detail_and_url() {
        assert_eq!(
            SeventeenLiveSite.try_parse_url("https://17.live/en/live/123456"),
            Some("123456".to_string())
        );
        let json = r#"{"status":2,"caption":"Sing","userInfo":{"displayName":"Mika"},"rtmpUrls":[{"url":"https://pull.17app.co/live.flv"}]}"#;
        let (snap, tiers) = parse_live_json(json, "123456").unwrap();
        assert!(snap.is_live);
        assert_eq!(tiers[0].1[0].format, StreamFormat::Flv);
    }
}
