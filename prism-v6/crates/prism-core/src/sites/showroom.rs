//! SHOWROOM adapter: `/api/live/onlives`, `/api/room/status`, `/api/room/profile`,
//! `/api/live/live_info`, `/api/live/streaming_url` (HLS ABR + FLV), and comment WS metadata.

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

pub const SR_ORIGIN: &str = "https://www.showroom-live.com";
pub const SR_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

fn headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), SR_UA.to_string());
    h.insert("referer".to_string(), format!("{SR_ORIGIN}/"));
    h
}

fn media_headers() -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), SR_UA.to_string());
    h.insert("origin".to_string(), SR_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{SR_ORIGIN}/"));
    h
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

pub fn parse_streaming_url_json(body: &str) -> PrismResult<Vec<(PlayQuality, PlayLine)>> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "showroom".to_string(),
        message: format!("streaming_url invalid json: {e}"),
    })?;
    let rows = root
        .get("streaming_url_list")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let m_hdrs = media_headers();
    let mut tiers = Vec::new();
    for row in rows {
        let Some(url) = row
            .get("url")
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("https://"))
        else {
            continue;
        };
        let label = row
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("original")
            .to_string();
        let stype = row.get("type").and_then(Value::as_str).unwrap_or("hls");
        let fmt = if stype.contains("flv") || url.contains(".flv") {
            StreamFormat::Flv
        } else {
            StreamFormat::Hls
        };
        let q_num = row.get("quality").and_then(json_i64).unwrap_or(0) as i32;
        tiers.push((
            PlayQuality {
                id: format!("{stype}:{q_num}"),
                label,
                sort_order: q_num,
                codec: None,
            },
            PlayLine {
                line_id: stype.to_string(),
                url: url.to_string(),
                format: fmt,
                codec: None,
                headers: m_hdrs.clone(),
                expires_at_ms: None,
            },
        ));
    }
    tiers.sort_by_key(|a| std::cmp::Reverse(a.0.sort_order));
    Ok(tiers)
}

pub struct ShowroomAdapter {
    client: Arc<StealthTlsClient>,
    origin_base: String,
}

impl ShowroomAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            origin_base: SR_ORIGIN.to_string(),
        }
    }

    async fn resolve_room_number(&self, room_id: &str) -> PrismResult<i64> {
        let trimmed = ShowroomSite.parse_room_id(room_id)?;
        if let Ok(n) = trimmed.parse::<i64>() {
            return Ok(n);
        }
        let url = format!(
            "{}/api/room/status?room_url_key={}",
            self.origin_base,
            percent_encode_component(&trimmed)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "showroom",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "showroom".to_string(),
            message: format!("room/status invalid json: {e}"),
        })?;
        root.get("room_id")
            .and_then(json_i64)
            .filter(|id| *id > 0)
            .ok_or_else(|| PrismError::NotFound(format!("showroom room `{trimmed}` not found")))
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let num = self.resolve_room_number(room_id).await?;
        let prof_url = format!("{}/api/room/profile?room_id={num}", self.origin_base);
        let info_url = format!("{}/api/live/live_info?room_id={num}", self.origin_base);
        let req_headers = headers();
        let (prof_r, info_r) = tokio::join!(
            self.client.send_request_full(
                Method::GET,
                &prof_url,
                &req_headers,
                None,
                "showroom",
                NetworkMode::ProxyRecommended,
            ),
            self.client.send_request_full(
                Method::GET,
                &info_url,
                &req_headers,
                None,
                "showroom",
                NetworkMode::ProxyRecommended,
            )
        );
        let prof: Value = serde_json::from_slice(&prof_r?.body).map_err(|e| PrismError::Parse {
            platform: "showroom".to_string(),
            message: format!("profile invalid json: {e}"),
        })?;
        let info: Value = serde_json::from_slice(&info_r?.body).map_err(|e| PrismError::Parse {
            platform: "showroom".to_string(),
            message: format!("live_info invalid json: {e}"),
        })?;
        let is_live = info.get("live_status").and_then(json_i64) == Some(2);
        let nick = prof
            .get("room_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut metadata = BTreeMap::new();
        if let Some(host) = info.get("bcsvr_host").and_then(Value::as_str) {
            metadata.insert("bcsvr_host".to_string(), host.to_string());
        }
        if let Some(key) = info.get("bcsvr_key").and_then(Value::as_str) {
            metadata.insert("bcsvr_key".to_string(), key.to_string());
        }
        Ok(RoomSnapshot {
            platform_id: "showroom".to_string(),
            room_id: num.to_string(),
            title: nick.clone(),
            creator_name: nick,
            cover_url: prof
                .get("image")
                .and_then(Value::as_str)
                .filter(|s| s.starts_with("http"))
                .map(ToString::to_string),
            is_live,
            domain: DomainClassifier::classify("", &[]),
            aspect: AspectProfile::Auto,
            language: Some("ja".to_string()),
            content_rating: ContentRating::General,
            tags: vec![],
            metadata,
        })
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let num = self.resolve_room_number(room_id).await?;
        let url = format!(
            "{}/api/live/streaming_url?room_id={num}&abr_available=1",
            self.origin_base
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "showroom",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "showroom".to_string(),
            message: format!("streaming_url invalid UTF-8: {e}"),
        })?;
        let tiers = parse_streaming_url_json(&text)?;
        if tiers.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "showroom room `{num}` is offline"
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
            platform_id: "showroom".to_string(),
            room_id: num.to_string(),
            applied_quality_id: applied,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self) -> PrismResult<LiveRoomPage> {
        let url = format!("{}/api/live/onlives", self.origin_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "showroom",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "showroom".to_string(),
            message: format!("onlives invalid json: {e}"),
        })?;
        let mut rooms = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if let Some(genres) = root.get("onlives").and_then(Value::as_array) {
            for g in genres {
                if let Some(lives) = g.get("lives").and_then(Value::as_array) {
                    for l in lives {
                        let Some(rid) = l.get("room_id").and_then(json_i64) else {
                            continue;
                        };
                        if !seen.insert(rid) {
                            continue;
                        }
                        let name = l
                            .get("main_name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        rooms.push(RoomSnapshot {
                            platform_id: "showroom".to_string(),
                            room_id: rid.to_string(),
                            title: name.clone(),
                            creator_name: name,
                            cover_url: l
                                .get("image")
                                .and_then(Value::as_str)
                                .filter(|s| s.starts_with("http"))
                                .map(ToString::to_string),
                            is_live: true,
                            domain: DomainClassifier::classify("", &[]),
                            aspect: AspectProfile::Auto,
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
        let q = keyword.trim().to_ascii_lowercase();
        let pop = self.fetch_popular().await?;
        let rooms = pop
            .rooms
            .into_iter()
            .filter(|r| r.room_id.contains(&q) || r.creator_name.to_ascii_lowercase().contains(&q))
            .collect();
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
        let snap = self.fetch_room_detail(room_id, None).await?;
        let host = snap.metadata.get("bcsvr_host").cloned().unwrap_or_default();
        let key = snap.metadata.get("bcsvr_key").cloned().unwrap_or_default();
        if host.is_empty() || key.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "showroom room `{}` has no live comment server",
                snap.room_id
            )));
        }
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), SR_ORIGIN.to_string());
        h.insert("user-agent".to_string(), SR_UA.to_string());
        Ok(DanmakuEndpoint {
            platform_id: "showroom".to_string(),
            room_id: snap.room_id,
            urls: vec![format!("wss://{host}/")],
            token: key,
            uid: 0,
            buvid: String::new(),
            headers: h,
        })
    }
}

pub struct ShowroomSite;

impl LiveSite for ShowroomSite {
    fn platform_id(&self) -> &'static str {
        "showroom"
    }

    fn display_name(&self) -> &'static str {
        "SHOWROOM"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        if !parsed
            .host_str()?
            .eq_ignore_ascii_case("www.showroom-live.com")
        {
            return None;
        }
        if let Some((_, rid)) = parsed.query_pairs().find(|(k, _)| k == "room_id") {
            if !rid.is_empty() {
                return Some(rid.into_owned());
            }
        }
        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["r", key, ..] if !key.is_empty() => Some((*key).to_string()),
            [key] if !key.is_empty() => Some((*key).to_string()),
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
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "showroom".to_string(),
            message: format!("invalid showroom room id or key: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_showroom_streaming_url_list() {
        let json = r#"{"streaming_url_list":[{"type":"hls","label":"original","quality":1000,"url":"https://hls.showroom-cdn.com/live/1.m3u8"}]}"#;
        let tiers = parse_streaming_url_json(json).unwrap();
        assert_eq!(tiers[0].1.format, StreamFormat::Hls);
    }
}
