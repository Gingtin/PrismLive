//! Inke (映客) live adapter: app hot list `simpleall`, `live_share_pc`, `now_publish`
//! (H.264 Wangsu FLV + HEVC Zego FLV), and showcase nickname search. No v5 danmaku.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::Value;

use crate::{DomainClassifier, LiveSite};

pub const INKE_ORIGIN: &str = "https://www.inke.cn";
pub const INKE_WEB_API: &str = "https://webapi.busi.inke.cn/web";
pub const INKE_APP_API: &str = "https://service.inke.cn/api/live";
pub const INKE_UA: &str = "Mozilla/5.0";

fn is_uid(s: &str) -> bool {
    !s.is_empty() && s.len() <= 18 && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn json_str_or_num(v: &Value) -> Option<String> {
    v.as_str()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| v.as_i64().map(|n| n.to_string()))
        .or_else(|| v.as_u64().map(|n| n.to_string()))
}

fn headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), INKE_UA.to_string());
    h.insert("origin".to_string(), INKE_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{INKE_ORIGIN}/"));
    h
}

fn media_headers() -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), INKE_UA.to_string());
    h.insert("origin".to_string(), INKE_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{INKE_ORIGIN}/"));
    h
}

fn https_img(v: Option<&Value>) -> Option<String> {
    let raw = v.and_then(Value::as_str)?.trim();
    if raw.is_empty() {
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

fn parse_app_live_card(item: &Value) -> Option<RoomSnapshot> {
    let creator = item.get("creator")?;
    let uid = creator.get("id").and_then(json_str_or_num)?;
    if !is_uid(&uid) {
        return None;
    }
    let nick = creator
        .get("nick")
        .and_then(Value::as_str)
        .unwrap_or(&uid)
        .trim()
        .to_string();
    let raw_title = item
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let title = if raw_title.is_empty() || raw_title == "正在直播中" {
        nick.clone()
    } else {
        raw_title.to_string()
    };
    let mut metadata = BTreeMap::new();
    if let Some(lid) = item.get("id").and_then(json_str_or_num) {
        metadata.insert("live_id".to_string(), lid);
    }
    Some(RoomSnapshot {
        platform_id: "inke".to_string(),
        room_id: uid,
        title: title.clone(),
        creator_name: nick,
        cover_url: https_img(item.get("cover")).or_else(|| https_img(creator.get("portrait"))),
        is_live: true,
        domain: DomainClassifier::classify("", &[title]),
        aspect: AspectProfile::Portrait9x16,
        language: Some("zh-CN".to_string()),
        content_rating: ContentRating::General,
        tags: vec![],
        metadata,
    })
}

fn parse_web_card(item: &Value) -> Option<RoomSnapshot> {
    let uid = item.get("uid").and_then(json_str_or_num)?;
    if !is_uid(&uid) {
        return None;
    }
    let nick = item
        .get("nick")
        .and_then(Value::as_str)
        .unwrap_or(&uid)
        .trim()
        .to_string();
    let raw_title = item
        .get("live_name")
        .or_else(|| item.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let title = if raw_title.is_empty() || raw_title == "正在直播中" {
        nick.clone()
    } else {
        raw_title.to_string()
    };
    Some(RoomSnapshot {
        platform_id: "inke".to_string(),
        room_id: uid,
        title: title.clone(),
        creator_name: nick,
        cover_url: https_img(item.get("cover")).or_else(|| https_img(item.get("portrait"))),
        is_live: true,
        domain: DomainClassifier::classify("", &[title]),
        aspect: AspectProfile::Portrait9x16,
        language: Some("zh-CN".to_string()),
        content_rating: ContentRating::General,
        tags: vec![],
        metadata: BTreeMap::new(),
    })
}

pub struct InkeAdapter {
    client: Arc<StealthTlsClient>,
    web_api: String,
    app_api: String,
}

impl InkeAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            web_api: INKE_WEB_API.to_string(),
            app_api: INKE_APP_API.to_string(),
        }
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let uid = InkeSite.parse_room_id(room_id)?;
        let url = format!("{}/live_share_pc?uid={uid}", self.web_api);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "inke",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "inke".to_string(),
            message: format!("live_share_pc invalid json: {e}"),
        })?;
        let code = root.get("error_code").and_then(json_i64).unwrap_or(-1);
        if code == 1099999920 {
            return Ok(RoomSnapshot {
                platform_id: "inke".to_string(),
                room_id: uid.clone(),
                title: String::new(),
                creator_name: uid,
                cover_url: None,
                is_live: false,
                domain: DomainClassifier::classify("", &[]),
                aspect: AspectProfile::Portrait9x16,
                language: Some("zh-CN".to_string()),
                content_rating: ContentRating::General,
                tags: vec![],
                metadata: BTreeMap::new(),
            });
        }
        if code != 0 {
            return Err(PrismError::Parse {
                platform: "inke".to_string(),
                message: format!("live_share_pc error_code={code}"),
            });
        }
        let data = root.get("data").unwrap_or(&Value::Null);
        let media = data.get("media_info").unwrap_or(data);
        let nick = media
            .get("nick")
            .and_then(Value::as_str)
            .or_else(|| {
                data.get("live_info")
                    .and_then(|l| l.get("creator"))
                    .and_then(|c| c.get("nick"))
                    .and_then(Value::as_str)
            })
            .unwrap_or(&uid)
            .to_string();
        let raw_title = data
            .get("live_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let title = if raw_title.is_empty() || raw_title == "正在直播中" {
            nick.clone()
        } else {
            raw_title.to_string()
        };
        let status = data.get("status").and_then(json_i64).unwrap_or(1);
        let mut metadata = BTreeMap::new();
        if let Some(lid) = data.get("liveid").and_then(json_str_or_num) {
            metadata.insert("live_id".to_string(), lid);
        }
        Ok(RoomSnapshot {
            platform_id: "inke".to_string(),
            room_id: uid,
            title: title.clone(),
            creator_name: nick,
            cover_url: https_img(media.get("portrait")),
            is_live: status == 1,
            domain: DomainClassifier::classify("", &[title]),
            aspect: AspectProfile::Portrait9x16,
            language: Some("zh-CN".to_string()),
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
        let uid = InkeSite.parse_room_id(room_id)?;
        let url = format!("{}/now_publish?id={uid}", self.app_api);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "inke",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "inke".to_string(),
            message: format!("now_publish invalid json: {e}"),
        })?;
        let live = root.get("live").filter(|v| v.is_object()).ok_or_else(|| {
            PrismError::StreamUnavailable(format!("inke room `{uid}` is offline"))
        })?;
        let m_hdrs = media_headers();
        let mut qualities = Vec::new();
        let mut line_map: HashMap<String, Vec<PlayLine>> = HashMap::new();
        if let Some(u) = live
            .get("stream_addr")
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("http"))
        {
            qualities.push(PlayQuality {
                id: "flv".to_string(),
                label: "FLV (H.264)".to_string(),
                sort_order: 2,
                codec: Some("avc".to_string()),
            });
            line_map.insert(
                "flv".to_string(),
                vec![PlayLine {
                    line_id: "ws".to_string(),
                    url: u.to_string(),
                    format: StreamFormat::Flv,
                    codec: Some("avc".to_string()),
                    headers: m_hdrs.clone(),
                    expires_at_ms: None,
                }],
            );
        }
        if let Some(u) = live
            .get("stream_multi_addr")
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("http"))
        {
            qualities.push(PlayQuality {
                id: "origin".to_string(),
                label: "原画 (HEVC)".to_string(),
                sort_order: 1,
                codec: Some("hevc".to_string()),
            });
            line_map.insert(
                "origin".to_string(),
                vec![PlayLine {
                    line_id: "zego".to_string(),
                    url: u.to_string(),
                    format: StreamFormat::Flv,
                    codec: Some("hevc".to_string()),
                    headers: m_hdrs,
                    expires_at_ms: None,
                }],
            );
        }
        if qualities.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "inke room `{uid}` has no playable stream URLs"
            )));
        }
        let applied = quality_id
            .filter(|q| line_map.contains_key(*q))
            .map(ToString::to_string)
            .unwrap_or_else(|| qualities[0].id.clone());
        let lines = line_map.remove(&applied).unwrap_or_default();
        Ok(PlayResolution {
            platform_id: "inke".to_string(),
            room_id: uid,
            applied_quality_id: applied,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self) -> PrismResult<LiveRoomPage> {
        let url = format!("{}/simpleall", self.app_api);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "inke",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "inke".to_string(),
            message: format!("simpleall invalid json: {e}"),
        })?;
        let lives = root
            .get("lives")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = lives.iter().filter_map(parse_app_live_card).collect();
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
        if let Ok(uid) = InkeSite.parse_room_id(trimmed) {
            if let Ok(snap) = self.fetch_room_detail(&uid, None).await {
                return Ok(LiveRoomPage {
                    rooms: vec![snap],
                    has_more: false,
                });
            }
        }
        let q = trimmed.to_ascii_lowercase();
        let mut pool = Vec::new();
        let mut seen = HashSet::new();
        if let Ok(hot) = self.fetch_popular().await {
            for r in hot.rooms {
                if seen.insert(r.room_id.clone()) {
                    pool.push(r);
                }
            }
        }
        let top_url = format!("{}/Live_top_pc", self.web_api);
        if let Ok(resp) = self
            .client
            .send_request_full(
                Method::GET,
                &top_url,
                &headers(),
                None,
                "inke",
                NetworkMode::Direct,
            )
            .await
        {
            if let Ok(root) = serde_json::from_slice::<Value>(&resp.body) {
                if let Some(arr) = root
                    .get("data")
                    .and_then(|d| d.get("list"))
                    .and_then(Value::as_array)
                {
                    for item in arr {
                        if let Some(card) = parse_web_card(item) {
                            if seen.insert(card.room_id.clone()) {
                                pool.push(card);
                            }
                        }
                    }
                }
            }
        }
        let rooms = pool
            .into_iter()
            .filter(|r| {
                r.creator_name.to_ascii_lowercase().contains(&q)
                    || r.title.to_ascii_lowercase().contains(&q)
                    || r.room_id.contains(&q)
            })
            .collect();
        Ok(LiveRoomPage {
            rooms,
            has_more: false,
        })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        _room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        Err(PrismError::InvalidArgument(
            "inke does not have a danmaku adapter in v5/v6".to_string(),
        ))
    }
}

pub struct InkeSite;

impl LiveSite for InkeSite {
    fn platform_id(&self) -> &'static str {
        "inke"
    }

    fn display_name(&self) -> &'static str {
        "映客直播"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "www.inke.cn" && host != "inke.cn" && host != "mlive.inke.cn" {
            return None;
        }
        if let Some((_, uid)) = parsed.query_pairs().find(|(k, _)| k == "uid") {
            if is_uid(&uid) {
                return Some(uid.into_owned());
            }
        }
        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["live", "live", id] | ["room", id] if is_uid(id) => Some((*id).to_string()),
            _ => None,
        }
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim();
        if is_uid(trimmed) {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "inke".to_string(),
            message: format!("invalid inke uid: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_inke_simpleall_card_and_url() {
        assert_eq!(
            InkeSite.try_parse_url("https://www.inke.cn/live/live/123456"),
            Some("123456".to_string())
        );
        let row = serde_json::json!({
            "id": 999,
            "name": "正在直播中",
            "creator": {"id": 123456, "nick": "小映", "portrait": "http://img.inke.test/a.jpg"}
        });
        let snap = parse_app_live_card(&row).unwrap();
        assert_eq!(snap.title, "小映");
        assert_eq!(
            snap.cover_url.as_deref(),
            Some("https://img.inke.test/a.jpg")
        );
    }
}
