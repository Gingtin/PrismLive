//! Baidu Live (百度直播) adapter: signed `tiebac.baidu.com/livefeed/feed`,
//! `mbd.baidu.com/searchbox` cmd=371 room detail & multi-CDN FLV/HLS/HEVC streams.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::{json, Value};

use crate::crypto::{md5_hex, percent_encode_component};
use crate::{DomainClassifier, LiveSite};

pub const BAIDU_ORIGIN: &str = "https://live.baidu.com";
pub const BAIDU_FEED_URL: &str = "https://tiebac.baidu.com/livefeed/feed";
pub const BAIDU_ROOM_URL: &str = "https://mbd.baidu.com/searchbox";
const FEED_SECRET: &str = "CtmXzYPtdE58nCCcvqM0ectyqW3N5rfY";
const BAIDU_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

fn is_room_id(s: &str) -> bool {
    (6..=20).contains(&s.len()) && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn api_headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), BAIDU_UA.to_string());
    h.insert(
        "accept".to_string(),
        "application/json, text/plain, */*".to_string(),
    );
    h.insert("origin".to_string(), BAIDU_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{BAIDU_ORIGIN}/"));
    h
}

fn media_headers(room_id: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), BAIDU_UA.to_string());
    h.insert("origin".to_string(), BAIDU_ORIGIN.to_string());
    h.insert(
        "referer".to_string(),
        format!("{BAIDU_ORIGIN}/m/room/{room_id}"),
    );
    h
}

fn sign_feed(fields: &BTreeMap<&'static str, String>) -> String {
    let canonical = fields
        .iter()
        .filter(|(k, _)| **k != "sign")
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    md5_hex(format!("{canonical}&{FEED_SECRET}").as_bytes())
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

pub fn parse_room_371_json(
    body: &str,
    room_id: &str,
) -> PrismResult<(RoomSnapshot, Vec<(PlayQuality, PlayLine)>)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "baidulive".to_string(),
        message: format!("searchbox 371 invalid json: {e}"),
    })?;
    let cmd = root
        .get("data")
        .and_then(|d| d.get("371"))
        .filter(|v| v.is_object())
        .ok_or_else(|| PrismError::NotFound(format!("baidulive room `{room_id}` not found")))?;
    let err = cmd.get("error_code").and_then(json_i64).unwrap_or(0);
    if err == 1 || err == 4 {
        return Err(PrismError::NotFound(format!(
            "baidulive room `{room_id}` not found (error_code={err})"
        )));
    }
    let data = cmd.get("data").unwrap_or(cmd);
    let room = data.get("room").unwrap_or(data);
    let video = data.get("video").unwrap_or(room);
    let status = room
        .get("status")
        .or_else(|| data.get("status"))
        .and_then(json_i64)
        .unwrap_or(-99);
    // Baidu room command 371: status 0 = live, -1/1 = preview, 2/20 = offline, 3 = replay.
    let is_live = status == 0;
    let title = room
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let nick = data
        .get("author")
        .and_then(|a| a.get("name"))
        .or_else(|| room.get("anchor_name"))
        .and_then(Value::as_str)
        .unwrap_or(room_id)
        .to_string();
    let m_hdrs = media_headers(room_id);
    let mut tiers = Vec::new();
    for (key, qid, label, fmt, codec, sort) in [
        (
            "live_flv_url_origin",
            "origin_flv",
            "原画 (FLV)",
            StreamFormat::Flv,
            Some("avc"),
            3,
        ),
        (
            "live_hls_url_origin",
            "origin_hls",
            "原画 (HLS)",
            StreamFormat::Hls,
            Some("avc"),
            2,
        ),
        (
            "hevc_url",
            "origin_hevc",
            "原画 (HEVC)",
            StreamFormat::Flv,
            Some("hevc"),
            1,
        ),
    ] {
        if let Some(u) = video
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("http"))
        {
            tiers.push((
                PlayQuality {
                    id: qid.to_string(),
                    label: label.to_string(),
                    sort_order: sort,
                    codec: codec.map(ToString::to_string),
                },
                PlayLine {
                    line_id: key.to_string(),
                    url: u.to_string(),
                    format: fmt,
                    codec: codec.map(ToString::to_string),
                    headers: m_hdrs.clone(),
                    expires_at_ms: None,
                },
            ));
        }
    }
    let mut metadata = BTreeMap::new();
    if let Some(chat_hls) = cmd
        .get("chat_msg_hls_url")
        .or_else(|| data.get("chat_msg_hls_url"))
        .or_else(|| video.get("msg_hls_url"))
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("http") && s.contains(".m3u8"))
    {
        let normalized = if let Some(rest) = chat_hls.strip_prefix("http://") {
            format!("https://{rest}")
        } else {
            chat_hls.to_string()
        };
        metadata.insert("chat_msg_hls_url".to_string(), normalized);
    }
    let snap = RoomSnapshot {
        platform_id: "baidulive".to_string(),
        room_id: room_id.to_string(),
        title: title.clone(),
        creator_name: nick,
        cover_url: room
            .get("cover")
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
    Ok((snap, tiers))
}

pub struct BaiduLiveAdapter {
    client: Arc<StealthTlsClient>,
    feed_url: String,
    room_url: String,
}

impl BaiduLiveAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            feed_url: BAIDU_FEED_URL.to_string(),
            room_url: BAIDU_ROOM_URL.to_string(),
        }
    }

    async fn fetch_371(
        &self,
        room_id: &str,
    ) -> PrismResult<(RoomSnapshot, Vec<(PlayQuality, PlayLine)>)> {
        let id = BaiduLiveSite.parse_room_id(room_id)?;
        let did = format!("prism{}", now_secs());
        let data_json = json!({
            "data": { "room_id": id, "device_id": did, "source_type": 0 },
            "replay_slice": 0,
            "nid": "",
            "schemeParams": {
                "src_pre": "pc",
                "src_suf": "other",
                "shareTaskInfo": json!({ "room_id": id }).to_string()
            }
        })
        .to_string();
        let url = format!(
            "{}?cmd=371&action=star&service=bdbox&osname=pc&data={}&ua=360_740_ANDROID_0&bd_vid=&uid={did}&_={}",
            self.room_url,
            percent_encode_component(&data_json),
            now_ms()
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &api_headers(),
                None,
                "baidulive",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "baidulive".to_string(),
            message: format!("371 invalid UTF-8: {e}"),
        })?;
        parse_room_371_json(&text, &id)
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        Ok(self.fetch_371(room_id).await?.0)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let (snap, tiers) = self.fetch_371(room_id).await?;
        if tiers.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "baidulive room `{}` is offline or has no playable streams",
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
            platform_id: "baidulive".to_string(),
            room_id: snap.room_id,
            applied_quality_id: applied,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self, page: u32) -> PrismResult<LiveRoomPage> {
        let mut form: BTreeMap<&'static str, String> = BTreeMap::new();
        form.insert("appname", "pclive".to_string());
        form.insert("sid", String::new());
        form.insert("ua", "320_480_pc_1.0_0".to_string());
        form.insert("uid", format!("prism{}", now_secs()));
        form.insert("timestamp", now_secs().to_string());
        form.insert("source", "pclive".to_string());
        form.insert("resource", "banner,tab,feed".to_string());
        form.insert("scene", "pc_channel".to_string());
        form.insert("session_id", String::new());
        form.insert(
            "refresh_type",
            if page <= 1 { "0" } else { "1" }.to_string(),
        );
        form.insert("refresh_index", page.max(1).to_string());
        form.insert("tab", "rec".to_string());
        form.insert("channel_id", "570".to_string());
        let sign = sign_feed(&form);
        form.insert("sign", sign);

        let body = form
            .iter()
            .map(|(k, v)| format!("{k}={}", percent_encode_component(v)))
            .collect::<Vec<_>>()
            .join("&");
        let mut h = api_headers();
        h.insert(
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        );
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &self.feed_url,
                &h,
                Some(Bytes::from(body)),
                "baidulive",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "baidulive".to_string(),
            message: format!("feed invalid json: {e}"),
        })?;
        let items = root
            .get("data")
            .and_then(|d| d.get("feed"))
            .and_then(|f| f.get("items").or(Some(f)))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut rooms = Vec::new();
        for item in items {
            let Some(rid) = item
                .get("room_id")
                .or_else(|| item.get("id"))
                .and_then(|v| {
                    v.as_str()
                        .map(ToString::to_string)
                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                })
            else {
                continue;
            };
            if !is_room_id(&rid) {
                continue;
            }
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let nick = item
                .get("host")
                .and_then(|h| h.get("name"))
                .or_else(|| item.get("author_name"))
                .or_else(|| item.get("uname"))
                .and_then(Value::as_str)
                .unwrap_or(&rid)
                .to_string();
            let live_status = item.get("live_status").and_then(json_i64).unwrap_or(1);
            rooms.push(RoomSnapshot {
                platform_id: "baidulive".to_string(),
                room_id: rid,
                title: title.clone(),
                creator_name: nick,
                cover_url: item
                    .get("cover")
                    .or_else(|| item.get("poster"))
                    .and_then(Value::as_str)
                    .filter(|s| s.starts_with("http"))
                    .map(ToString::to_string),
                is_live: live_status == 1,
                domain: DomainClassifier::classify("", &[title]),
                aspect: AspectProfile::Auto,
                language: Some("zh-CN".to_string()),
                content_rating: ContentRating::General,
                tags: vec![],
                metadata: BTreeMap::new(),
            });
        }
        let has_more = rooms.len() >= 10;
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn search_rooms(&self, keyword: &str) -> PrismResult<LiveRoomPage> {
        if let Ok(id) = BaiduLiveSite.parse_room_id(keyword) {
            let snap = self.fetch_room_detail(&id, None).await?;
            return Ok(LiveRoomPage {
                rooms: vec![snap],
                has_more: false,
            });
        }
        Ok(LiveRoomPage {
            rooms: vec![],
            has_more: false,
        })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let (snap, _) = self.fetch_371(room_id).await?;
        let chat_url = snap
            .metadata
            .get("chat_msg_hls_url")
            .cloned()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                PrismError::StreamUnavailable(format!(
                    "baidulive room `{}` has no chat_msg_hls_url",
                    snap.room_id
                ))
            })?;
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), BAIDU_ORIGIN.to_string());
        h.insert(
            "referer".to_string(),
            format!("{BAIDU_ORIGIN}/m/room/{}", snap.room_id),
        );
        h.insert("user-agent".to_string(), BAIDU_UA.to_string());
        Ok(DanmakuEndpoint {
            platform_id: "baidulive".to_string(),
            room_id: snap.room_id,
            urls: vec![chat_url],
            token: String::new(),
            uid: 0,
            buvid: String::new(),
            headers: h,
        })
    }
}

pub struct BaiduLiveSite;

impl LiveSite for BaiduLiveSite {
    fn platform_id(&self) -> &'static str {
        "baidulive"
    }

    fn display_name(&self) -> &'static str {
        "百度直播"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        if !parsed.host_str()?.eq_ignore_ascii_case("live.baidu.com") {
            return None;
        }
        if let Some((_, rid)) = parsed.query_pairs().find(|(k, _)| k == "room_id") {
            if is_room_id(&rid) {
                return Some(rid.into_owned());
            }
        }
        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["m", "room", id, ..] if is_room_id(id) => Some((*id).to_string()),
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
            platform: "baidulive".to_string(),
            message: format!("invalid baidulive room id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_baidu_room_url_and_371_streams() {
        assert_eq!(
            BaiduLiveSite.try_parse_url("https://live.baidu.com/m/room/9876543"),
            Some("9876543".to_string())
        );
        let json = r#"{"data":{"371":{"error_code":0,"data":{"room":{"status":0,"title":"发布会"},"video":{"live_flv_url_origin":"https://hls-live.bdstatic.com/a.flv"}}}}}"#;
        let (snap, tiers) = parse_room_371_json(json, "9876543").unwrap();
        assert!(snap.is_live);
        assert_eq!(tiers[0].1.format, StreamFormat::Flv);
    }
}
