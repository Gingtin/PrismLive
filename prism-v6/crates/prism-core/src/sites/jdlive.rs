//! JD Live (京东直播) adapter: `liveListWithTabToM` featured directory,
//! `getImmediatePlayToM` HLS/FLV/replay resolution, and `secret=1` app-only restriction.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::{json, Value};

use crate::crypto::percent_encode_component;
use crate::{DomainClassifier, LiveSite};

pub const JD_WEB_ORIGIN: &str = "https://lives.jd.com";
pub const JD_API_BASE: &str = "https://api.m.jd.com";
pub const JD_UA: &str =
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148";

fn is_live_id(s: &str) -> bool {
    (5..=18).contains(&s.len()) && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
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

fn api_headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), JD_UA.to_string());
    h.insert(
        "accept".to_string(),
        "application/json, text/plain, */*".to_string(),
    );
    h.insert("origin".to_string(), JD_WEB_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{JD_WEB_ORIGIN}/"));
    h
}

fn media_headers(live_id: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), JD_UA.to_string());
    h.insert("origin".to_string(), JD_WEB_ORIGIN.to_string());
    h.insert(
        "referer".to_string(),
        format!("{JD_WEB_ORIGIN}/#/{live_id}"),
    );
    h
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn parse_play_json(
    body: &str,
    live_id: &str,
) -> PrismResult<(RoomSnapshot, Vec<(PlayQuality, PlayLine)>)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "jdlive".to_string(),
        message: format!("getImmediatePlayToM invalid json: {e}"),
    })?;
    let data = root.get("data").filter(|v| v.is_object()).unwrap_or(&root);
    let status = data.get("status").and_then(json_i64).unwrap_or(-1);
    let app_only = data.get("secret").and_then(json_i64) == Some(1);
    let is_live = status == 1;
    let is_replay = status == 3;
    let mut metadata = BTreeMap::new();
    if app_only {
        metadata.insert("restriction".to_string(), "app_only".to_string());
    }
    if is_replay {
        metadata.insert("is_replay".to_string(), "true".to_string());
    }
    let m_hdrs = media_headers(live_id);
    let mut tiers = Vec::new();
    if !app_only && is_live {
        if let Some(u) = data
            .get("h5VideoUrl")
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("https://"))
        {
            tiers.push((
                PlayQuality {
                    id: "hls".to_string(),
                    label: "HLS（推荐）".to_string(),
                    sort_order: 2,
                    codec: None,
                },
                PlayLine {
                    line_id: "hls".to_string(),
                    url: u.to_string(),
                    format: StreamFormat::Hls,
                    codec: None,
                    headers: m_hdrs.clone(),
                    expires_at_ms: None,
                },
            ));
        }
        for key in ["videoUrl", "pcVideoUrl"] {
            if let Some(u) = data
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| s.starts_with("https://"))
            {
                tiers.push((
                    PlayQuality {
                        id: "flv".to_string(),
                        label: "FLV 原始线路".to_string(),
                        sort_order: 1,
                        codec: None,
                    },
                    PlayLine {
                        line_id: "flv".to_string(),
                        url: u.to_string(),
                        format: StreamFormat::Flv,
                        codec: None,
                        headers: m_hdrs.clone(),
                        expires_at_ms: None,
                    },
                ));
                break;
            }
        }
    } else if !app_only && is_replay {
        for key in ["h5VideoUrl", "videoUrl", "pcVideoUrl"] {
            if let Some(u) = data
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| s.starts_with("https://") && s.contains("300hu.com"))
            {
                tiers.push((
                    PlayQuality {
                        id: "replay".to_string(),
                        label: "原画 (回放)".to_string(),
                        sort_order: 3,
                        codec: None,
                    },
                    PlayLine {
                        line_id: "replay".to_string(),
                        url: u.to_string(),
                        format: StreamFormat::Hls,
                        codec: None,
                        headers: m_hdrs,
                        expires_at_ms: None,
                    },
                ));
                break;
            }
        }
    }
    let snap = RoomSnapshot {
        platform_id: "jdlive".to_string(),
        room_id: live_id.to_string(),
        title: String::new(),
        creator_name: String::new(),
        cover_url: None,
        is_live: is_live || is_replay,
        domain: DomainClassifier::classify("直播购物", &[]),
        aspect: AspectProfile::Portrait9x16,
        language: Some("zh-CN".to_string()),
        content_rating: ContentRating::General,
        tags: vec!["购物".to_string()],
        metadata,
    };
    Ok((snap, tiers))
}

pub struct JdLiveAdapter {
    client: Arc<StealthTlsClient>,
    api_base: String,
}

impl JdLiveAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            api_base: JD_API_BASE.to_string(),
        }
    }

    async fn fetch_play_raw(
        &self,
        room_id: &str,
    ) -> PrismResult<(RoomSnapshot, Vec<(PlayQuality, PlayLine)>)> {
        let id = JdLiveSite.parse_room_id(room_id)?;
        let body_param = json!({ "liveId": id }).to_string();
        let url = format!(
            "{}/api?appid=h5-live&functionId=getImmediatePlayToM&t={}&body={}",
            self.api_base,
            now_ms(),
            percent_encode_component(&body_param)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &api_headers(),
                None,
                "jdlive",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "jdlive".to_string(),
            message: format!("play invalid UTF-8: {e}"),
        })?;
        parse_play_json(&text, &id)
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        Ok(self.fetch_play_raw(room_id).await?.0)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let (snap, tiers) = self.fetch_play_raw(room_id).await?;
        if snap.metadata.get("restriction").map(String::as_str) == Some("app_only") {
            return Err(PrismError::StreamUnavailable(format!(
                "jdlive room `{}` is JD App only",
                snap.room_id
            )));
        }
        if tiers.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "jdlive room `{}` is offline or has no playable stream",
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
            platform_id: "jdlive".to_string(),
            room_id: snap.room_id,
            applied_quality_id: applied,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self, page: u32) -> PrismResult<LiveRoomPage> {
        let p = page.max(1);
        let ts = now_ms();
        let count = (p - 1) * 30;
        let body_param = json!({
            "tabId": 1,
            "currentCount": count.to_string(),
            "page": p,
            "timestamp": ts
        })
        .to_string();
        let url = format!(
            "{}/api?appid=h5-live&functionId=liveListWithTabToM&v={ts}&body={}",
            self.api_base,
            percent_encode_component(&body_param)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &api_headers(),
                None,
                "jdlive",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "jdlive".to_string(),
            message: format!("liveListWithTabToM invalid UTF-8: {e}"),
        })?;
        let (rooms, next_count) = parse_popular_json(&text)?;
        let has_more = !rooms.is_empty() && next_count.is_some_and(|n| n > u64::from(count));
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn search_rooms(&self, keyword: &str) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if let Ok(id) = JdLiveSite.parse_room_id(trimmed) {
            if let Ok(snap) = self.fetch_room_detail(&id, None).await {
                return Ok(LiveRoomPage {
                    rooms: vec![snap],
                    has_more: false,
                });
            }
        }
        let q = trimmed.to_ascii_lowercase();
        let pop = self.fetch_popular(1).await?;
        let rooms = pop
            .rooms
            .into_iter()
            .filter(|r| {
                r.room_id.contains(&q)
                    || r.creator_name.to_ascii_lowercase().contains(&q)
                    || r.title.to_ascii_lowercase().contains(&q)
            })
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
        let id = JdLiveSite.parse_room_id(room_id)?;
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), JD_WEB_ORIGIN.to_string());
        h.insert("referer".to_string(), format!("{JD_WEB_ORIGIN}/"));
        h.insert("user-agent".to_string(), JD_UA.to_string());
        Ok(DanmakuEndpoint {
            platform_id: "jdlive".to_string(),
            room_id: id,
            urls: vec![format!("{}/api", self.api_base)],
            token: String::new(),
            uid: 0,
            buvid: String::new(),
            headers: h,
        })
    }
}

pub struct JdLiveSite;

impl LiveSite for JdLiveSite {
    fn platform_id(&self) -> &'static str {
        "jdlive"
    }

    fn display_name(&self) -> &'static str {
        "京东直播"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        if !parsed.host_str()?.eq_ignore_ascii_case("lives.jd.com") {
            return None;
        }
        let frag = parsed.fragment()?;
        let rest = frag.strip_prefix('/').unwrap_or(frag);
        let id = rest.split(['/', '?']).next()?;
        if is_live_id(id) {
            Some(id.to_string())
        } else {
            None
        }
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim();
        if is_live_id(trimmed) {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "jdlive".to_string(),
            message: format!("invalid jdlive id: `{trimmed}`"),
        })
    }
}

/// Parses `liveListWithTabToM` featured directory JSON (matching upstream `liveId ?? id`).
pub fn parse_popular_json(body: &str) -> PrismResult<(Vec<RoomSnapshot>, Option<u64>)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "jdlive".to_string(),
        message: format!("liveListWithTabToM invalid json: {e}"),
    })?;
    let data = root.get("data").unwrap_or(&root);
    let next_count = data
        .get("currentCount")
        .and_then(json_i64)
        .and_then(|n| u64::try_from(n).ok());
    let rows = data
        .get("list")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    let mut rooms = Vec::new();
    for card in rows {
        if card.get("templateType").and_then(json_i64) != Some(1) {
            continue;
        }
        let Some(item) = card.get("data") else {
            continue;
        };
        let Some(lid) = item
            .get("liveId")
            .or_else(|| item.get("id"))
            .and_then(json_str_or_num)
        else {
            continue;
        };
        if !is_live_id(&lid) || !seen.insert(lid.clone()) {
            continue;
        }
        let nick = item
            .get("userName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&nick)
            .to_string();
        let status = item.get("status").and_then(json_i64).unwrap_or(0);
        let mut metadata = BTreeMap::new();
        if let Some(pv) = item.get("pv").and_then(json_i64).filter(|&n| n >= 0) {
            metadata.insert("total_views".to_string(), pv.to_string());
        }
        rooms.push(RoomSnapshot {
            platform_id: "jdlive".to_string(),
            room_id: lid,
            title: title.clone(),
            creator_name: nick,
            cover_url: item
                .get("indexImage")
                .and_then(Value::as_str)
                .filter(|s| s.starts_with("https://"))
                .map(ToString::to_string),
            is_live: status == 1,
            domain: DomainClassifier::classify("直播购物", &[title]),
            aspect: AspectProfile::Portrait9x16,
            language: Some("zh-CN".to_string()),
            content_rating: ContentRating::General,
            tags: vec!["购物".to_string()],
            metadata,
        });
    }
    Ok((rooms, next_count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_jd_fragment_url_and_play_json() {
        assert_eq!(
            JdLiveSite.try_parse_url("https://lives.jd.com/#/48378944?origin=0"),
            Some("48378944".to_string())
        );
        let json = r#"{"data":{"liveId":"48378944","status":1,"secret":0,"h5VideoUrl":"https://live.jdcloud.com/live/48378944.m3u8"}}"#;
        let (snap, tiers) = parse_play_json(json, "48378944").unwrap();
        assert!(snap.is_live);
        assert_eq!(tiers[0].1.format, StreamFormat::Hls);

        let pop_json = r#"{"code":"0","data":{"currentCount":37,"list":[{"templateType":-100,"cardId":"28"},{"templateType":1,"data":{"id":50307475,"userName":"旗舰店","title":"直播间","status":1,"indexImage":"https://img.360buyimg.com/a.jpg","pv":120}}]}}"#;
        let (rooms, next) = parse_popular_json(pop_json).unwrap();
        assert_eq!(next, Some(37));
        assert_eq!(rooms.len(), 1);
        assert_eq!(rooms[0].room_id, "50307475");
        assert!(rooms[0].is_live);
    }
}
