//! Six Rooms (六间房直播) adapter: `coop-mobile-getlivelistnew.php`, room page UID lookup,
//! and `coop-mobile-inroom.php` FLV stream resolution.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use bytes::Bytes;
use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::Value;

use crate::crypto::percent_encode_component;
use crate::{DomainClassifier, LiveSite};

pub const SIXROOM_ORIGIN: &str = "https://v.6.cn";
pub const SIXROOM_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

fn is_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 16 && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
}

fn headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), SIXROOM_UA.to_string());
    h.insert("referer".to_string(), format!("{SIXROOM_ORIGIN}/"));
    h
}

fn media_headers(room_id: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), SIXROOM_UA.to_string());
    h.insert("origin".to_string(), SIXROOM_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{SIXROOM_ORIGIN}/{room_id}"));
    h
}

fn extract_ruid_from_room_html(html: &str) -> Option<String> {
    // 6.cn room pages embed `rid: '<user id>', roomid: <room number>` in script.
    let mut search = html;
    while let Some(pos) = search.find("rid") {
        let rest = search[pos + 3..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let val = after_colon.trim_start();
            let q = val.as_bytes().first().copied();
            if q == Some(b'\'') || q == Some(b'"') {
                let inner = &val[1..];
                let digits: String = inner.chars().take_while(|c| c.is_ascii_digit()).collect();
                if is_id(&digits) && inner[digits.len()..].starts_with(q.unwrap_or(b'\'') as char) {
                    let tail = inner[digits.len() + 1..].trim_start();
                    if tail.starts_with(',') && tail[..tail.len().min(64)].contains("roomid") {
                        return Some(digits);
                    }
                }
            }
        }
        search = &search[pos + 3..];
    }
    for pat in ["\"ruid\":\"", "ruid="] {
        if let Some(pos) = html.find(pat) {
            let rest = &html[pos + pat.len()..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if is_id(&digits) {
                return Some(digits);
            }
        }
    }
    None
}

pub fn parse_inroom_json(
    body: &str,
    room_id: &str,
) -> PrismResult<(RoomSnapshot, Option<PlayLine>)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "sixroom".to_string(),
        message: format!("inroom invalid json: {e}"),
    })?;
    let content = root.get("content").ok_or_else(|| PrismError::Parse {
        platform: "sixroom".to_string(),
        message: "inroom missing content".to_string(),
    })?;
    let room_info = content.get("roominfo").unwrap_or(&Value::Null);
    let live_info = content.get("liveinfo").unwrap_or(&Value::Null);
    let flv_title = live_info
        .get("flvtitle")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let live_id = live_info
        .get("id")
        .and_then(|v| {
            v.as_str()
                .map(ToString::to_string)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })
        .unwrap_or_default();
    let is_private = content
        .get("isPriveRoom")
        .and_then(|v| v.as_bool().or_else(|| v.as_i64().map(|n| n == 1)))
        .unwrap_or(false);
    let is_live = !live_id.is_empty() && !flv_title.is_empty();
    let mut metadata = BTreeMap::new();
    if is_private {
        metadata.insert("restriction".to_string(), "private".to_string());
    }
    let nick = room_info
        .get("alias")
        .and_then(Value::as_str)
        .unwrap_or(room_id)
        .to_string();
    let title = live_info
        .get("title")
        .or_else(|| room_info.get("userMood"))
        .and_then(Value::as_str)
        .unwrap_or(&nick)
        .to_string();
    let line = if is_live && !is_private {
        Some(PlayLine {
            line_id: "wlive".to_string(),
            url: format!("https://wlive.6rooms.com/httpflv/{flv_title}.flv"),
            format: StreamFormat::Flv,
            codec: None,
            headers: media_headers(room_id),
            expires_at_ms: None,
        })
    } else {
        None
    };
    let snap = RoomSnapshot {
        platform_id: "sixroom".to_string(),
        room_id: room_id.to_string(),
        title: title.clone(),
        creator_name: nick,
        cover_url: live_info
            .get("spredPic")
            .or_else(|| live_info.get("pospic"))
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("http"))
            .map(ToString::to_string),
        is_live,
        domain: DomainClassifier::classify("", &[title]),
        aspect: AspectProfile::Auto,
        language: Some("zh-CN".to_string()),
        content_rating: ContentRating::General,
        tags: vec![],
        metadata,
    };
    Ok((snap, line))
}

pub struct SixRoomAdapter {
    client: Arc<StealthTlsClient>,
    origin_base: String,
}

impl SixRoomAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            origin_base: SIXROOM_ORIGIN.to_string(),
        }
    }

    async fn fetch_inroom(&self, room_id: &str) -> PrismResult<(RoomSnapshot, Option<PlayLine>)> {
        let id = SixRoomSite.parse_room_id(room_id)?;
        let page_url = format!("{}/{id}", self.origin_base);
        let page_resp = self
            .client
            .send_request_full(
                Method::GET,
                &page_url,
                &headers(),
                None,
                "sixroom",
                NetworkMode::Direct,
            )
            .await?;
        let html = String::from_utf8_lossy(&page_resp.body);
        let ruid = extract_ruid_from_room_html(&html).unwrap_or_else(|| id.clone());
        let inroom_url = format!(
            "{}/coop/mobile/index.php?padapi=coop-mobile-inroom.php",
            self.origin_base
        );
        let mut h = headers();
        h.insert(
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        );
        h.insert(
            "referer".to_string(),
            "https://ios.6.cn/?ver=8.0.3&build=4".to_string(),
        );
        let body = format!("av=3.1&encpass=&logiuid=&project=v6iphone&rate=1&rid=&ruid={ruid}");
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &inroom_url,
                &h,
                Some(Bytes::from(body)),
                "sixroom",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "sixroom".to_string(),
            message: format!("inroom invalid UTF-8: {e}"),
        })?;
        parse_inroom_json(&text, &id)
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        Ok(self.fetch_inroom(room_id).await?.0)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        _quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let (snap, line_opt) = self.fetch_inroom(room_id).await?;
        if snap.metadata.get("restriction").map(String::as_str) == Some("private") {
            return Err(PrismError::StreamUnavailable(format!(
                "sixroom `{}` is a private room",
                snap.room_id
            )));
        }
        let line = line_opt.ok_or_else(|| {
            PrismError::StreamUnavailable(format!("sixroom `{}` is offline", snap.room_id))
        })?;
        Ok(PlayResolution {
            platform_id: "sixroom".to_string(),
            room_id: snap.room_id,
            applied_quality_id: "source".to_string(),
            qualities: vec![PlayQuality {
                id: "source".to_string(),
                label: "原画".to_string(),
                sort_order: 100,
                codec: None,
            }],
            lines: vec![line],
        })
    }

    pub async fn fetch_popular(&self, page: u32, page_size: u32) -> PrismResult<LiveRoomPage> {
        let size = page_size.clamp(1, 50);
        let url = format!(
            "{}/coop/mobile/index.php?padapi=coop-mobile-getlivelistnew.php&av=3.1&encpass=&logiuid=&isnew=1&size={size}&p={}&type=u0",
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
                "sixroom",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "sixroom".to_string(),
            message: format!("getlivelistnew invalid json: {e}"),
        })?;
        let rows = root
            .get("content")
            .and_then(|c| c.get("u0").or_else(|| c.get("roomlist")))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut rooms = Vec::new();
        for row in rows {
            let Some(rid) = row.get("rid").or_else(|| row.get("uid")).and_then(|v| {
                v.as_str()
                    .map(ToString::to_string)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            }) else {
                continue;
            };
            if !is_id(&rid) {
                continue;
            }
            let nick = row
                .get("username")
                .or_else(|| row.get("alias"))
                .and_then(Value::as_str)
                .unwrap_or(&rid)
                .to_string();
            let title = row
                .get("livetitle")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&nick)
                .to_string();
            rooms.push(RoomSnapshot {
                platform_id: "sixroom".to_string(),
                room_id: rid,
                title,
                creator_name: nick,
                cover_url: row
                    .get("pic")
                    .or_else(|| row.get("pospic"))
                    .or_else(|| row.get("picuser"))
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
        let has_more = rooms.len() >= usize::try_from(size).unwrap_or(20);
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn search_rooms(&self, keyword: &str) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if let Ok(id) = SixRoomSite.parse_room_id(trimmed) {
            if let Ok(snap) = self.fetch_room_detail(&id, None).await {
                return Ok(LiveRoomPage {
                    rooms: vec![snap],
                    has_more: false,
                });
            }
        }
        let url = format!(
            "{}/search.php?type=use&key={}",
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
                "sixroom",
                NetworkMode::Direct,
            )
            .await?;
        let html = String::from_utf8_lossy(&resp.body);
        let mut rooms = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for chunk in html.split("href=\"/").skip(1) {
            let digits: String = chunk.chars().take_while(|c| c.is_ascii_digit()).collect();
            if digits.len() >= 4 && digits.len() <= 12 && seen.insert(digits.clone()) {
                rooms.push(RoomSnapshot {
                    platform_id: "sixroom".to_string(),
                    room_id: digits.clone(),
                    title: digits.clone(),
                    creator_name: digits,
                    cover_url: None,
                    is_live: false,
                    domain: DomainClassifier::classify("", &[]),
                    aspect: AspectProfile::Auto,
                    language: Some("zh-CN".to_string()),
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
        _cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let id = SixRoomSite.parse_room_id(room_id)?;
        let page_url = format!("{}/{id}", self.origin_base);
        let page_resp = self
            .client
            .send_request_full(
                Method::GET,
                &page_url,
                &headers(),
                None,
                "sixroom",
                NetworkMode::Direct,
            )
            .await?;
        let html = String::from_utf8_lossy(&page_resp.body);
        let ruid = extract_ruid_from_room_html(&html).unwrap_or_else(|| id.clone());
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), SIXROOM_ORIGIN.to_string());
        h.insert("referer".to_string(), format!("{SIXROOM_ORIGIN}/{id}"));
        h.insert("user-agent".to_string(), SIXROOM_UA.to_string());
        h.insert("x-prism-sixroom-uid".to_string(), ruid.clone());
        Ok(DanmakuEndpoint {
            platform_id: "sixroom".to_string(),
            room_id: id,
            urls: vec![format!("{}/room/getChat.php?rid={ruid}", self.origin_base)],
            token: String::new(),
            uid: ruid.parse::<u64>().unwrap_or(0),
            buvid: String::new(),
            headers: h,
        })
    }
}

pub struct SixRoomSite;

impl LiveSite for SixRoomSite {
    fn platform_id(&self) -> &'static str {
        "sixroom"
    }

    fn display_name(&self) -> &'static str {
        "六间房直播"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        if !parsed.host_str()?.eq_ignore_ascii_case("v.6.cn") {
            return None;
        }
        let seg = parsed.path_segments()?.find(|s| !s.is_empty())?;
        if is_id(seg) {
            Some(seg.to_string())
        } else {
            None
        }
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim();
        if is_id(trimmed) {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "sixroom".to_string(),
            message: format!("invalid sixroom id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sixroom_inroom_flv() {
        let json = r#"{"content":{"isPriveRoom":0,"roominfo":{"alias":"主播A"},"liveinfo":{"id":"55","flvtitle":"v123-55","title":"歌房"}}}"#;
        let (snap, line) = parse_inroom_json(json, "12345").unwrap();
        assert!(snap.is_live);
        assert_eq!(
            line.unwrap().url,
            "https://wlive.6rooms.com/httpflv/v123-55.flv"
        );
    }
}
