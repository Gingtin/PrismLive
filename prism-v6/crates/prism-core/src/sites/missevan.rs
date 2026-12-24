//! Missevan (猫耳 FM) live audio adapter + guest FM_SESS danmaku bootstrap.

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

pub const MISSEVAN_ORIGIN: &str = "https://fm.missevan.com";
pub const MISSEVAN_USER_AGENT: &str = "Mozilla/5.0";
const PLACEHOLDER_COVER_PATH: &str = "/avatars/icon01.png";

fn headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), MISSEVAN_USER_AGENT.to_string());
    h.insert("origin".to_string(), MISSEVAN_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{MISSEVAN_ORIGIN}/"));
    h
}

fn media_headers() -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), MISSEVAN_USER_AGENT.to_string());
    h.insert("origin".to_string(), MISSEVAN_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{MISSEVAN_ORIGIN}/"));
    h
}

fn is_room_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 18 && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn normalize_img(v: Option<&Value>) -> Option<String> {
    let raw = v.and_then(Value::as_str)?.trim();
    if raw.is_empty() || raw.contains(PLACEHOLDER_COVER_PATH) {
        return None;
    }
    if raw.starts_with("//") {
        Some(format!("https:{raw}"))
    } else if let Some(rest) = raw.strip_prefix("http://") {
        Some(format!("https://{rest}"))
    } else if raw.starts_with("https://") {
        Some(raw.to_string())
    } else {
        None
    }
}

fn upgrade_pull_url(raw: &str, ext: &str) -> Option<String> {
    let trimmed = raw.trim();
    let candidate = if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("https://{rest}")
    } else {
        trimmed.to_string()
    };
    let parsed = url::Url::parse(&candidate).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if parsed.scheme() != "https" || !host.ends_with(".bilivideo.com") {
        return None;
    }
    if !parsed.path().ends_with(ext) {
        return None;
    }
    Some(candidate)
}

fn parse_room_row(row: &Value) -> Option<RoomSnapshot> {
    let room_id = row
        .get("room_id")
        .and_then(|v| {
            v.as_str()
                .map(ToString::to_string)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })
        .filter(|s| is_room_id(s))?;
    let open = row
        .get("status")
        .and_then(|s| s.get("open"))
        .and_then(json_i64)?;
    if open != 0 && open != 1 {
        return None;
    }
    let title = row
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let creator_name = row
        .get("creator_username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let area = row
        .get("catalog_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let cover_url = normalize_img(row.get("cover_url"));
    let mut metadata = BTreeMap::new();
    if let Some(score) = row
        .get("statistics")
        .and_then(|s| s.get("score"))
        .and_then(json_i64)
        .filter(|s| *s >= 0)
    {
        metadata.insert("heat".to_string(), score.to_string());
    }
    Some(RoomSnapshot {
        platform_id: "missevan".to_string(),
        room_id,
        title: title.clone(),
        creator_name,
        cover_url,
        is_live: open == 1,
        domain: DomainClassifier::classify(area, &[title]),
        aspect: AspectProfile::Auto,
        language: Some("zh-CN".to_string()),
        content_rating: ContentRating::General,
        tags: if area.is_empty() {
            vec![]
        } else {
            vec![area.to_string()]
        },
        metadata,
    })
}

pub fn parse_detail_json(
    body: &str,
    room_id: &str,
) -> PrismResult<(RoomSnapshot, Vec<PlayLine>, String)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "missevan".to_string(),
        message: format!("live/{room_id} invalid json: {e}"),
    })?;
    let code = root.get("code").and_then(json_i64).unwrap_or(-1);
    if code == 500030004 {
        return Err(PrismError::NotFound(format!(
            "missevan room `{room_id}` not found"
        )));
    }
    if code != 0 {
        return Err(PrismError::Parse {
            platform: "missevan".to_string(),
            message: format!("live/{room_id} error code {code}"),
        });
    }
    let info = root
        .get("info")
        .filter(|v| v.is_object())
        .ok_or_else(|| PrismError::Parse {
            platform: "missevan".to_string(),
            message: "live detail missing info".to_string(),
        })?;
    let room = info.get("room").ok_or_else(|| PrismError::Parse {
        platform: "missevan".to_string(),
        message: "live detail missing room".to_string(),
    })?;
    let mut snap = parse_room_row(room).ok_or_else(|| PrismError::Parse {
        platform: "missevan".to_string(),
        message: format!("invalid missevan room payload for `{room_id}`"),
    })?;
    let mut lines = Vec::new();
    if snap.is_live {
        let m_hdrs = media_headers();
        if let Some(ch) = room.get("channel") {
            if let Some(flv) = ch
                .get("flv_pull_url")
                .and_then(Value::as_str)
                .and_then(|u| upgrade_pull_url(u, ".flv"))
            {
                lines.push(PlayLine {
                    line_id: "flv".to_string(),
                    url: flv,
                    format: StreamFormat::Flv,
                    codec: None,
                    headers: m_hdrs.clone(),
                    expires_at_ms: None,
                });
            }
            if let Some(hls) = ch
                .get("hls_pull_url")
                .and_then(Value::as_str)
                .and_then(|u| upgrade_pull_url(u, ".m3u8"))
            {
                lines.push(PlayLine {
                    line_id: "hls".to_string(),
                    url: hls,
                    format: StreamFormat::Hls,
                    codec: None,
                    headers: m_hdrs,
                    expires_at_ms: None,
                });
            }
        }
        snap.metadata
            .insert("audio_only_platform".to_string(), "true".to_string());
    }
    let mut ws_url = format!("wss://im.missevan.com/ws?room_id={}", snap.room_id);
    if let Some(arr) = info.get("websocket").and_then(Value::as_array) {
        for entry in arr {
            if let Some(raw) = entry.as_str() {
                if let Ok(parsed) = url::Url::parse(raw.trim()) {
                    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
                    if parsed.scheme() == "wss"
                        && (host == "missevan.com" || host.ends_with(".missevan.com"))
                    {
                        ws_url = if raw.contains("room_id=") {
                            raw.trim().to_string()
                        } else {
                            let sep = if raw.contains('?') { '&' } else { '?' };
                            format!("{}{sep}room_id={}", raw.trim(), snap.room_id)
                        };
                        break;
                    }
                }
            }
        }
    }
    Ok((snap, lines, ws_url))
}

pub struct MissevanAdapter {
    client: Arc<StealthTlsClient>,
    api_base: String,
}

impl MissevanAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self::with_base_url(client, MISSEVAN_ORIGIN)
    }

    pub fn with_base_url(client: Arc<StealthTlsClient>, api_base: impl Into<String>) -> Self {
        Self {
            client,
            api_base: api_base.into().trim_end_matches('/').to_string(),
        }
    }

    async fn get_detail(
        &self,
        room_id: &str,
    ) -> PrismResult<(RoomSnapshot, Vec<PlayLine>, String)> {
        let id = MissevanSite.parse_room_id(room_id)?;
        let url = format!("{}/api/v2/live/{id}", self.api_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "missevan",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "missevan".to_string(),
            message: format!("detail invalid UTF-8: {e}"),
        })?;
        parse_detail_json(&text, &id)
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
        _quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let (snap, lines, _) = self.get_detail(room_id).await?;
        if !snap.is_live || lines.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "missevan room `{}` is offline or has no stream URLs",
                snap.room_id
            )));
        }
        Ok(PlayResolution {
            platform_id: "missevan".to_string(),
            room_id: snap.room_id,
            applied_quality_id: "10000".to_string(),
            qualities: vec![PlayQuality {
                id: "10000".to_string(),
                label: "原画".to_string(),
                sort_order: 100,
                codec: None,
            }],
            lines,
        })
    }

    pub async fn fetch_popular(&self, page: u32) -> PrismResult<LiveRoomPage> {
        let p = page.max(1);
        let url = format!("{}/api/v2/chatroom/open/list?p={p}", self.api_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "missevan",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "missevan".to_string(),
            message: format!("open/list invalid json: {e}"),
        })?;
        let info = root.get("info").ok_or_else(|| PrismError::Parse {
            platform: "missevan".to_string(),
            message: "open/list missing info".to_string(),
        })?;
        let rows = info
            .get("Datas")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = rows
            .iter()
            .filter_map(parse_room_row)
            .filter(|r| r.is_live)
            .collect();
        let max_page = info
            .get("pagination")
            .and_then(|pg| pg.get("maxpage"))
            .and_then(json_i64)
            .unwrap_or(0);
        Ok(LiveRoomPage {
            rooms,
            has_more: i64::from(p) < max_page,
        })
    }

    pub async fn search_rooms(&self, keyword: &str, page: u32) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            return Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            });
        }
        if let Ok(id) = MissevanSite.parse_room_id(trimmed) {
            if let Ok(snap) = self.fetch_room_detail(&id, None).await {
                return Ok(LiveRoomPage {
                    rooms: vec![snap],
                    has_more: false,
                });
            }
        }
        let clipped: String = trimmed.chars().take(100).collect();
        let p = page.max(1);
        let url = format!(
            "{}/api/v2/chatroom/search?s={}&p={p}&page_size=20",
            self.api_base,
            percent_encode_component(&clipped)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "missevan",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "missevan".to_string(),
            message: format!("search invalid json: {e}"),
        })?;
        let info = root.get("info").ok_or_else(|| PrismError::Parse {
            platform: "missevan".to_string(),
            message: "search missing info".to_string(),
        })?;
        let rows = info
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = rows.iter().filter_map(parse_room_row).collect();
        let max_page = info
            .get("pagination")
            .and_then(|pg| pg.get("maxpage"))
            .and_then(json_i64)
            .unwrap_or(0);
        Ok(LiveRoomPage {
            rooms,
            has_more: i64::from(p) < max_page,
        })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let (snap, _, ws_url) = self.get_detail(room_id).await?;
        let sess_url = format!("{}/api/user/info", self.api_base);
        let sess_resp = self
            .client
            .send_request_full(
                Method::GET,
                &sess_url,
                &headers(),
                None,
                "missevan",
                NetworkMode::Direct,
            )
            .await?;
        let fm_sess = sess_resp
            .set_cookies
            .iter()
            .find_map(|c| {
                let first = c.split(';').next()?.trim();
                let (k, v) = first.split_once('=')?;
                if k == "FM_SESS" && !v.is_empty() {
                    Some(v.to_string())
                } else {
                    None
                }
            })
            .ok_or_else(|| PrismError::Parse {
                platform: "missevan".to_string(),
                message: "api/user/info did not issue FM_SESS cookie".to_string(),
            })?;
        let mut h = media_headers();
        h.insert("cookie".to_string(), format!("FM_SESS={fm_sess}"));
        Ok(DanmakuEndpoint {
            platform_id: "missevan".to_string(),
            room_id: snap.room_id,
            urls: vec![ws_url],
            token: fm_sess,
            uid: 0,
            buvid: String::new(),
            headers: h,
        })
    }
}

pub struct MissevanSite;

impl LiveSite for MissevanSite {
    fn platform_id(&self) -> &'static str {
        "missevan"
    }

    fn display_name(&self) -> &'static str {
        "猫耳 FM"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        if !parsed.host_str()?.eq_ignore_ascii_case("fm.missevan.com") {
            return None;
        }
        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["live", id] if is_room_id(id) => Some((*id).to_string()),
            _ => None,
        }
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim();
        if is_room_id(trimmed) {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "missevan".to_string(),
            message: format!("invalid missevan room id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_missevan_live_room_and_upgrades_pull_urls() {
        let json = r#"{
            "code": 0,
            "info": {
                "room": {
                    "room_id": 123456,
                    "name": "晚安电台",
                    "creator_username": "阿猫",
                    "catalog_name": "助眠",
                    "cover_url": "https://static.maoercdn.com/avatars/icon01.png",
                    "status": {"open": 1},
                    "statistics": {"score": 9900},
                    "channel": {
                        "flv_pull_url": "http://d1--cn-gotcha04.bilivideo.com/live/123.flv?expires=1800000000",
                        "hls_pull_url": "http://d1--cn-gotcha04.bilivideo.com/live/123.m3u8?expires=1800000000"
                    }
                },
                "websocket": ["wss://im.missevan.com/ws?room_id=123456"]
            }
        }"#;
        let (snap, lines, ws) = parse_detail_json(json, "123456").unwrap();
        assert!(snap.is_live);
        assert!(snap.cover_url.is_none()); // placeholder filtered
        assert_eq!(lines.len(), 2);
        assert!(lines[0].url.starts_with("https://"));
        assert_eq!(ws, "wss://im.missevan.com/ws?room_id=123456");
    }
}
