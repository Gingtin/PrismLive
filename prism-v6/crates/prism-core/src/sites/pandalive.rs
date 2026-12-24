//! PandaTV (팬더티비) adapter with Cookie injection, private-mode/password/fans semantics, and Centrifugo chat.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use bytes::Bytes;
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

pub const PANDALIVE_API_BASE: &str = "https://api.pandalive.co.kr";
pub const PANDALIVE_ORIGIN: &str = "https://www.pandalive.co.kr";
pub const PANDALIVE_CHAT_SERVER: &str = "wss://chat-ws.neolive.kr/connection/websocket";
pub const PANDALIVE_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

fn flag_true(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        Some(Value::String(s)) => matches!(s.as_str(), "Y" | "y" | "1" | "true"),
        _ => false,
    }
}

fn area_name(code: &str) -> &'static str {
    match code.to_ascii_lowercase().as_str() {
        "ind" => "个人直播",
        "talk" => "聊天",
        "music" => "音乐",
        "game" => "游戏",
        "sports" => "体育",
        "etc" => "其他",
        _ => "",
    }
}

fn headers(referer: &str, cookie: &str) -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), PANDALIVE_USER_AGENT.to_string());
    h.insert(
        "accept".to_string(),
        "application/json, text/plain, */*".to_string(),
    );
    h.insert(
        "accept-language".to_string(),
        "ko-KR,ko;q=0.9,en;q=0.8".to_string(),
    );
    h.insert("origin".to_string(), PANDALIVE_ORIGIN.to_string());
    h.insert("referer".to_string(), referer.to_string());
    h.insert(
        "content-type".to_string(),
        "application/x-www-form-urlencoded".to_string(),
    );
    if !cookie.trim().is_empty() {
        h.insert("cookie".to_string(), cookie.trim().to_string());
    }
    h
}

fn media_headers(user_id: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), PANDALIVE_USER_AGENT.to_string());
    h.insert("origin".to_string(), PANDALIVE_ORIGIN.to_string());
    h.insert(
        "referer".to_string(),
        format!("{PANDALIVE_ORIGIN}/play/{user_id}"),
    );
    h
}

fn parse_live_card(row: &Value) -> Option<RoomSnapshot> {
    let id = row.get("userId").and_then(Value::as_str)?.trim();
    if id.is_empty() || !flag_true(row.get("isLive")) {
        return None;
    }
    let nick = row
        .get("userNick")
        .and_then(Value::as_str)
        .unwrap_or(id)
        .to_string();
    let title = row
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&nick)
        .to_string();
    let is_adult = flag_true(row.get("isAdult"));
    let is_pw = flag_true(row.get("isPw"));
    let cat_code = row.get("category").and_then(Value::as_str).unwrap_or("");
    let area = area_name(cat_code);
    let mut metadata = BTreeMap::new();
    if is_pw {
        metadata.insert("restriction".to_string(), "password".to_string());
    } else if row.get("type").and_then(Value::as_str) == Some("fan") {
        metadata.insert("restriction".to_string(), "subscribers_only".to_string());
    } else if is_adult {
        metadata.insert("restriction".to_string(), "adult".to_string());
    }
    Some(RoomSnapshot {
        platform_id: "pandalive".to_string(),
        room_id: id.to_string(),
        title: title.clone(),
        creator_name: nick,
        cover_url: row
            .get("thumbUrl")
            .or_else(|| row.get("ivsThumbnail"))
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("https://"))
            .map(ToString::to_string),
        is_live: true,
        domain: DomainClassifier::classify(area, &[title]),
        aspect: AspectProfile::Auto,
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
    })
}

/// Async live adapter for PandaTV.
pub struct PandaLiveAdapter {
    client: Arc<StealthTlsClient>,
    api_base: String,
}

impl PandaLiveAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self::with_base_url(client, PANDALIVE_API_BASE)
    }

    pub fn with_base_url(client: Arc<StealthTlsClient>, api_base: impl Into<String>) -> Self {
        Self {
            client,
            api_base: api_base.into().trim_end_matches('/').to_string(),
        }
    }

    async fn post_form(
        &self,
        path: &str,
        form: String,
        referer: &str,
        cookie: &str,
    ) -> PrismResult<Value> {
        let url = format!("{}{path}", self.api_base);
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &url,
                &headers(referer, cookie),
                Some(Bytes::from(form)),
                "pandalive",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "pandalive".to_string(),
            message: format!("{path} invalid json: {e}"),
        })
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let uid = PandaLiveSite.parse_room_id(room_id)?;
        let form = format!("userId={}&info=media", percent_encode_component(&uid));
        let root = self
            .post_form(
                "/v1/member/bj",
                form,
                &format!("{PANDALIVE_ORIGIN}/play/{uid}"),
                cookie.unwrap_or(""),
            )
            .await?;
        if root.get("result").and_then(Value::as_bool) != Some(true) {
            return Err(PrismError::Parse {
                platform: "pandalive".to_string(),
                message: format!(
                    "member/bj: {}",
                    root.get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("not found")
                ),
            });
        }
        let info = root.get("bjInfo");
        let media = root.get("media").filter(|m| m.is_object());
        let is_live = media.is_some_and(|m| flag_true(m.get("isLive")));
        let is_adult = media.is_some_and(|m| flag_true(m.get("isAdult")));
        let nick = info
            .and_then(|i| i.get("nick"))
            .and_then(Value::as_str)
            .unwrap_or(&uid)
            .to_string();
        let title = media
            .and_then(|m| m.get("title"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&nick)
            .to_string();
        Ok(RoomSnapshot {
            platform_id: "pandalive".to_string(),
            room_id: uid,
            title,
            creator_name: nick,
            cover_url: media
                .and_then(|m| m.get("thumbUrl"))
                .and_then(Value::as_str)
                .map(ToString::to_string),
            is_live,
            domain: DomainClassifier::classify("", &[]),
            aspect: AspectProfile::Auto,
            language: Some("ko".to_string()),
            content_rating: if is_adult {
                ContentRating::Nsfw
            } else {
                ContentRating::General
            },
            tags: vec![],
            metadata: BTreeMap::new(),
        })
    }

    async fn live_play_raw(&self, uid: &str, cookie: &str) -> PrismResult<Value> {
        let form = format!(
            "action=watch&userId={}&password=&shareLinkType=",
            percent_encode_component(uid)
        );
        self.post_form(
            "/v1/live/play",
            form,
            &format!("{PANDALIVE_ORIGIN}/play/{uid}"),
            cookie,
        )
        .await
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let uid = PandaLiveSite.parse_room_id(room_id)?;
        let ck = cookie.unwrap_or("");
        let root = self.live_play_raw(&uid, ck).await?;
        if root.get("result").and_then(Value::as_bool) != Some(true) {
            let code = root
                .get("errorData")
                .and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("refused");
            return Err(PrismError::Parse {
                platform: "pandalive".to_string(),
                message: format!("live/play refused: {code}"),
            });
        }
        let pl = root.get("PlayList").ok_or_else(|| PrismError::Parse {
            platform: "pandalive".to_string(),
            message: "live/play missing PlayList".to_string(),
        })?;
        let master = ["hls3", "hls2", "hls"]
            .iter()
            .find_map(|k| {
                pl.get(*k)
                    .and_then(|arr| arr.get(0))
                    .and_then(|v| v.get("url"))
                    .and_then(Value::as_str)
                    .filter(|s| s.starts_with("https://"))
            })
            .ok_or_else(|| PrismError::Parse {
                platform: "pandalive".to_string(),
                message: "live/play missing IVS HLS URL".to_string(),
            })?;
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                master,
                &headers(&format!("{PANDALIVE_ORIGIN}/play/{uid}"), ""),
                None,
                "pandalive",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let playlist = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "pandalive".to_string(),
            message: format!("ivs master invalid UTF-8: {e}"),
        })?;
        let variants = parse_hls_master_variants(&playlist, master, &media_headers(&uid))?;
        let qualities: Vec<_> = variants.iter().map(|(q, _)| q.clone()).collect();
        let selected = quality_id
            .and_then(|qid| variants.iter().find(|(q, _)| q.id == qid))
            .or_else(|| variants.first());
        let (applied_id, lines) = match selected {
            Some((q, l)) => (q.id.clone(), vec![l.clone()]),
            None => (String::new(), vec![]),
        };
        Ok(PlayResolution {
            platform_id: "pandalive".to_string(),
            room_id: uid,
            applied_quality_id: applied_id,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self, page: u32, include_nsfw: bool) -> PrismResult<LiveRoomPage> {
        let offset = (page.max(1) - 1) * 30;
        let form = format!("offset={offset}&limit=30&orderBy=hot");
        let root = self
            .post_form(
                "/v1/live/index",
                form,
                &format!("{PANDALIVE_ORIGIN}/live"),
                "",
            )
            .await?;
        let list = root
            .get("list")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = list
            .iter()
            .filter_map(parse_live_card)
            .filter(|r| include_nsfw || r.content_rating != ContentRating::Nsfw)
            .collect();
        let total = root
            .get("page")
            .and_then(|p| p.get("total"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        Ok(LiveRoomPage {
            has_more: u64::from(offset) + (list.len() as u64) < total,
            rooms,
        })
    }

    pub async fn search_rooms(
        &self,
        keyword: &str,
        page: u32,
        include_nsfw: bool,
    ) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if trimmed.len() < 2 {
            return Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            });
        }
        let offset = (page.max(1) - 1) * 20;
        let form = format!(
            "offset={offset}&limit=20&orderBy=user&searchVal={}",
            percent_encode_component(trimmed)
        );
        let root = self
            .post_form(
                "/v1/live/index",
                form,
                &format!("{PANDALIVE_ORIGIN}/search/live"),
                "",
            )
            .await?;
        let list = root
            .get("list")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = list
            .iter()
            .filter_map(parse_live_card)
            .filter(|r| include_nsfw || r.content_rating != ContentRating::Nsfw)
            .collect();
        let has_more = !rooms.is_empty();
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let uid = PandaLiveSite.parse_room_id(room_id)?;
        let root = self.live_play_raw(&uid, cookie.unwrap_or("")).await?;
        if root.get("result").and_then(Value::as_bool) != Some(true) {
            let code = root
                .get("errorData")
                .and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("refused");
            return Err(PrismError::Parse {
                platform: "pandalive".to_string(),
                message: format!("live/play refused for chat: {code}"),
            });
        }
        let channel = root
            .get("channel")
            .and_then(|v| {
                v.as_str()
                    .map(ToString::to_string)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .filter(|s| !s.is_empty())
            .ok_or_else(|| PrismError::Parse {
                platform: "pandalive".to_string(),
                message: "live/play missing chat channel".to_string(),
            })?;
        let token = root
            .get("token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| PrismError::Parse {
                platform: "pandalive".to_string(),
                message: "live/play missing chat token".to_string(),
            })?;
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), PANDALIVE_ORIGIN.to_string());
        h.insert("user-agent".to_string(), PANDALIVE_USER_AGENT.to_string());
        Ok(DanmakuEndpoint {
            platform_id: "pandalive".to_string(),
            room_id: channel,
            urls: vec![PANDALIVE_CHAT_SERVER.to_string()],
            token: token.to_string(),
            uid: 0,
            buvid: uid,
            headers: h,
        })
    }
}

pub struct PandaLiveSite;

impl LiveSite for PandaLiveSite {
    fn platform_id(&self) -> &'static str {
        "pandalive"
    }

    fn display_name(&self) -> &'static str {
        "PandaTV"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "pandalive.co.kr" && host != "www.pandalive.co.kr" {
            return None;
        }
        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["play", id, ..] | ["live", "play", id, ..] => Some((*id).to_string()),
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
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'@')
        {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "pandalive".to_string(),
            message: format!("invalid pandalive broadcaster id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_adult_pandalive_cards_as_nsfw() {
        let row = serde_json::json!({
            "userId": "daisy00",
            "userNick": "Daisy",
            "title": "Night",
            "isLive": "Y",
            "isAdult": "Y",
            "category": "talk"
        });
        let snap = parse_live_card(&row).unwrap();
        assert_eq!(snap.content_rating, ContentRating::Nsfw);
        assert_eq!(
            snap.metadata.get("restriction").map(String::as_str),
            Some("adult")
        );
    }
}
