//! Weibo Live (微博直播) adapter: `pc_recommend/list.json`, `show_pc_live.json`,
//! restriction flags (`watch_limit`), and replay HLS support. No v5 danmaku.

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

pub const WEIBO_ORIGIN: &str = "https://weibo.com";

fn is_live_id(s: &str) -> bool {
    let Some((prefix, rest)) = s.split_once(':') else {
        return false;
    };
    (3..=8).contains(&prefix.len())
        && prefix.bytes().all(|b| b.is_ascii_digit())
        && (16..=48).contains(&rest.len())
        && rest.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), "Mozilla/5.0".to_string());
    h.insert("referer".to_string(), format!("{WEIBO_ORIGIN}/l/wblive/"));
    h
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

pub fn parse_detail_json(
    body: &str,
    live_id: &str,
) -> PrismResult<(RoomSnapshot, Vec<PlayLine>, String)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "weibo".to_string(),
        message: format!("show_pc_live invalid json: {e}"),
    })?;
    let err_code = root.get("error_code").and_then(json_i64).unwrap_or(0);
    if err_code == 27401 {
        return Err(PrismError::NotFound(format!(
            "weibo live `{live_id}` not found"
        )));
    }
    let data = root
        .get("data")
        .filter(|v| v.is_object())
        .ok_or_else(|| PrismError::Parse {
            platform: "weibo".to_string(),
            message: "show_pc_live missing data".to_string(),
        })?;
    let status = data.get("status").and_then(json_i64).unwrap_or(-1);
    let watch_limit = data.get("watch_limit").and_then(json_i64).unwrap_or(0);
    let play_switch = data.get("play_switch").and_then(json_i64).unwrap_or(1);
    let is_live = status == 1;
    let is_replay = status == 3;
    let user = data.get("user").unwrap_or(&Value::Null);
    let nick = user
        .get("screenName")
        .and_then(Value::as_str)
        .unwrap_or(live_id)
        .to_string();
    let title = data
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or(&nick)
        .to_string();
    let mut metadata = BTreeMap::new();
    let restriction = if play_switch == 0 {
        Some("disabled")
    } else if watch_limit != 0 {
        Some(match watch_limit {
            8 => "app_only",
            10 | 11 => "private",
            12 => "paid",
            _ => "restricted",
        })
    } else {
        None
    };
    if let Some(r) = restriction {
        metadata.insert("restriction".to_string(), r.to_string());
    }
    if is_replay {
        metadata.insert("is_replay".to_string(), "true".to_string());
    }
    let snap = RoomSnapshot {
        platform_id: "weibo".to_string(),
        room_id: live_id.to_string(),
        title: title.clone(),
        creator_name: nick,
        cover_url: data
            .get("cover")
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("http"))
            .map(ToString::to_string),
        is_live: is_live || is_replay,
        domain: DomainClassifier::classify("", &[title]),
        aspect: AspectProfile::Auto,
        language: Some("zh-CN".to_string()),
        content_rating: ContentRating::General,
        tags: vec![],
        metadata,
    };

    let mut lines = Vec::new();
    let mut qid = "original".to_string();
    if restriction.is_none() {
        if is_live {
            for key in ["live_origin_flv_url", "live_origin_hls_url"] {
                if let Some(u) = data
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|s| s.starts_with("http"))
                {
                    if lines.iter().all(|l: &PlayLine| l.url != u) {
                        let fmt = if u.to_ascii_lowercase().contains(".m3u8") {
                            StreamFormat::Hls
                        } else {
                            StreamFormat::Flv
                        };
                        lines.push(PlayLine {
                            line_id: key.to_string(),
                            url: u.to_string(),
                            format: fmt,
                            codec: None,
                            headers: BTreeMap::new(),
                            expires_at_ms: None,
                        });
                    }
                }
            }
        } else if is_replay {
            qid = "replay".to_string();
            if let Some(u) = data
                .get("replay_origin_url")
                .and_then(Value::as_str)
                .filter(|s| s.starts_with("http"))
            {
                let upgraded = if let Some(rest) = u.strip_prefix("http://") {
                    format!("https://{rest}")
                } else {
                    u.to_string()
                };
                lines.push(PlayLine {
                    line_id: "replay".to_string(),
                    url: upgraded,
                    format: StreamFormat::Hls,
                    codec: None,
                    headers: BTreeMap::new(),
                    expires_at_ms: None,
                });
            }
        }
    }
    Ok((snap, lines, qid))
}

pub struct WeiboAdapter {
    client: Arc<StealthTlsClient>,
    origin_base: String,
}

impl WeiboAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            origin_base: WEIBO_ORIGIN.to_string(),
        }
    }

    async fn fetch_detail_raw(
        &self,
        room_id: &str,
    ) -> PrismResult<(RoomSnapshot, Vec<PlayLine>, String)> {
        let id = WeiboSite.parse_room_id(room_id)?;
        let url = format!(
            "{}/l/!/2/wblive/room/show_pc_live.json?live_id={}",
            self.origin_base,
            percent_encode_component(&id)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "weibo",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "weibo".to_string(),
            message: format!("detail invalid UTF-8: {e}"),
        })?;
        parse_detail_json(&text, &id)
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        Ok(self.fetch_detail_raw(room_id).await?.0)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        _quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let (snap, lines, qid) = self.fetch_detail_raw(room_id).await?;
        if let Some(r) = snap.metadata.get("restriction") {
            return Err(PrismError::StreamUnavailable(format!(
                "weibo broadcast `{}` is restricted ({r})",
                snap.room_id
            )));
        }
        if lines.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "weibo broadcast `{}` has ended or has no stream URLs",
                snap.room_id
            )));
        }
        let label = if qid == "replay" {
            "原画 (回放)"
        } else {
            "原始流"
        };
        Ok(PlayResolution {
            platform_id: "weibo".to_string(),
            room_id: snap.room_id,
            applied_quality_id: qid.clone(),
            qualities: vec![PlayQuality {
                id: qid,
                label: label.to_string(),
                sort_order: 100,
                codec: None,
            }],
            lines,
        })
    }

    pub async fn fetch_popular(&self) -> PrismResult<LiveRoomPage> {
        let url = format!(
            "{}/l/!/2/wblive/pc_recommend/list.json?count=100&uid=",
            self.origin_base
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "weibo",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "weibo".to_string(),
            message: format!("pc_recommend invalid json: {e}"),
        })?;
        let rows = root
            .get("data")
            .and_then(|d| d.get("data"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut rooms = Vec::new();
        for row in rows {
            let Some(lid) = row.get("liveid").and_then(Value::as_str) else {
                continue;
            };
            if !is_live_id(lid) {
                continue;
            }
            let nick = row
                .get("nickname")
                .and_then(Value::as_str)
                .unwrap_or(lid)
                .to_string();
            rooms.push(RoomSnapshot {
                platform_id: "weibo".to_string(),
                room_id: lid.to_string(),
                title: nick.clone(),
                creator_name: nick,
                cover_url: row
                    .get("cover")
                    .and_then(Value::as_str)
                    .filter(|s| s.starts_with("http"))
                    .map(ToString::to_string),
                is_live: true,
                domain: DomainClassifier::classify("", &[]),
                aspect: AspectProfile::Auto,
                language: Some("zh-CN".to_string()),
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

    pub async fn search_rooms(&self, keyword: &str) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if let Ok(id) = WeiboSite.parse_room_id(trimmed) {
            if let Ok(snap) = self.fetch_room_detail(&id, None).await {
                return Ok(LiveRoomPage {
                    rooms: vec![snap],
                    has_more: false,
                });
            }
        }
        let q = trimmed.to_ascii_lowercase();
        let pop = self.fetch_popular().await?;
        let rooms = pop
            .rooms
            .into_iter()
            .filter(|r| r.creator_name.to_ascii_lowercase().contains(&q))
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
            "weibo does not have a danmaku adapter in v5/v6".to_string(),
        ))
    }
}

pub struct WeiboSite;

impl LiveSite for WeiboSite {
    fn platform_id(&self) -> &'static str {
        "weibo"
    }

    fn display_name(&self) -> &'static str {
        "微博直播"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "weibo.com" && host != "www.weibo.com" && host != "m.weibo.cn" {
            return None;
        }
        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["l", "wblive", "p", "show", id, ..] if is_live_id(id) => Some((*id).to_string()),
            _ => None,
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
            platform: "weibo".to_string(),
            message: format!("invalid weibo live_id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_weibo_live_and_restrictions() {
        let json = r#"{
            "code": 100000, "error_code": 0,
            "data": {
                "liveId": "1022:2321325347923495092258",
                "status": 1, "watch_limit": 0, "play_switch": 1,
                "title": "发布会",
                "user": {"uid": 1, "screenName": "官微"},
                "live_origin_flv_url": "https://alilive.weibo.test/live.flv"
            }
        }"#;
        let (snap, lines, qid) = parse_detail_json(json, "1022:2321325347923495092258").unwrap();
        assert!(snap.is_live);
        assert_eq!(qid, "original");
        assert_eq!(lines[0].format, StreamFormat::Flv);
    }
}
