//! LOOK Live (网易云音乐 LOOK 直播) adapter using NetEase `weapi` AES-128-CBC envelope
//! with the web client's fixed `encSecKey` constant (pure Rust, zero unsafe).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use bytes::Bytes;
use cbc::Encryptor;
use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::{json, Value};

use crate::crypto::percent_encode_component;
use crate::{DomainClassifier, LiveSite};

type Aes128CbcEnc = Encryptor<aes::Aes128>;

pub const LOOK_ORIGIN: &str = "https://look.163.com";
pub const LOOK_API_ORIGIN: &str = "https://api.look.163.com";
const WEAPI_NONCE: &[u8; 16] = b"0CoJUm6Qyw8W8jud";
const WEAPI_SECRET: &[u8; 16] = b"0123456789abcdef";
const WEAPI_IV: &[u8; 16] = b"0102030405060708";
const WEAPI_ENC_SEC_KEY: &str = "257348aecb5e556c066de214e531faadd1c55d814f9be95fd06d6bff9f4c7a41f831f6394d5a3fd2e3881736d94a02ca919d952872e7d0a50ebfa1769a7a62d512f5f1ca21aec60bc3819a9c3ffca5eca9a0dba6d6f7249b06f5965ecfff3695b54e1c28f3f624750ed39e7de08fc8493242e26dbc49eab4a0449386854179";

fn is_room_id(s: &str) -> bool {
    (2..=18).contains(&s.len()) && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn aes128_cbc_b64(plaintext: &[u8], key: &[u8; 16]) -> PrismResult<String> {
    let enc = Aes128CbcEnc::new(key.into(), WEAPI_IV.into());
    let mut buf = vec![0u8; plaintext.len() + 16];
    buf[..plaintext.len()].copy_from_slice(plaintext);
    let ct = enc
        .encrypt_padded_mut::<Pkcs7>(&mut buf, plaintext.len())
        .map_err(|e| PrismError::Parse {
            platform: "looklive".to_string(),
            message: format!("weapi aes encrypt failed: {e}"),
        })?;
    Ok(BASE64.encode(ct))
}

fn weapi_form_body(payload: &Value) -> PrismResult<String> {
    let json_str = payload.to_string();
    let first = aes128_cbc_b64(json_str.as_bytes(), WEAPI_NONCE)?;
    let second = aes128_cbc_b64(first.as_bytes(), WEAPI_SECRET)?;
    Ok(format!(
        "params={}&encSecKey={WEAPI_ENC_SEC_KEY}",
        percent_encode_component(&second)
    ))
}

fn api_headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert(
        "accept".to_string(),
        "application/json, text/plain, */*".to_string(),
    );
    h.insert("origin".to_string(), LOOK_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{LOOK_ORIGIN}/"));
    h.insert("user-agent".to_string(), "Mozilla/5.0".to_string());
    h.insert(
        "content-type".to_string(),
        "application/x-www-form-urlencoded".to_string(),
    );
    h
}

fn media_headers(room_id: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("origin".to_string(), LOOK_ORIGIN.to_string());
    h.insert(
        "referer".to_string(),
        format!("{LOOK_ORIGIN}/live?id={room_id}"),
    );
    h.insert("user-agent".to_string(), "Mozilla/5.0".to_string());
    h
}

fn parse_card(row: &Value) -> Option<RoomSnapshot> {
    let room_id = row
        .get("liveRoomNo")
        .or_else(|| row.get("roomNo"))
        .and_then(|v| {
            v.as_str()
                .map(ToString::to_string)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })?;
    if !is_room_id(&room_id) {
        return None;
    }
    let nick = row
        .get("anchorName")
        .or_else(|| row.get("nickName"))
        .and_then(Value::as_str)
        .unwrap_or(&room_id)
        .to_string();
    let title = row
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or(&nick)
        .to_string();
    let is_audio = row.get("liveType").and_then(json_i64) == Some(2);
    Some(RoomSnapshot {
        platform_id: "looklive".to_string(),
        room_id,
        title: title.clone(),
        creator_name: nick,
        cover_url: row
            .get("cover")
            .or_else(|| row.get("verticalCover"))
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("http"))
            .map(ToString::to_string),
        is_live: true,
        domain: DomainClassifier::classify("音乐", &[title]),
        aspect: if is_audio {
            AspectProfile::AudioOnly
        } else {
            AspectProfile::Auto
        },
        language: Some("zh-CN".to_string()),
        content_rating: ContentRating::General,
        tags: vec!["音乐".to_string()],
        metadata: BTreeMap::new(),
    })
}

pub fn parse_room_v3_json(
    body: &str,
    room_id: &str,
) -> PrismResult<(RoomSnapshot, Vec<(PlayQuality, PlayLine)>)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "looklive".to_string(),
        message: format!("room/get/v3 invalid json: {e}"),
    })?;
    let code = root.get("code").and_then(json_i64).unwrap_or(-1);
    if code == 404 {
        return Err(PrismError::NotFound(format!(
            "looklive room `{room_id}` not found"
        )));
    }
    let data = root
        .get("data")
        .filter(|v| v.is_object())
        .ok_or_else(|| PrismError::Parse {
            platform: "looklive".to_string(),
            message: format!("room/get/v3 missing data (code={code})"),
        })?;
    let live_info = data
        .get("roomInfo")
        .or_else(|| data.get("live"))
        .unwrap_or(data);
    let room_status = data
        .get("liveStatus")
        .or_else(|| live_info.get("liveStatus"))
        .and_then(json_i64)
        .unwrap_or(0);
    let is_live = room_status == 1;
    let m_hdrs = media_headers(room_id);
    let mut tiers = Vec::new();
    let stream_obj = live_info
        .get("liveUrl")
        .or_else(|| live_info.get("liveStream"))
        .or_else(|| data.get("liveStream"))
        .unwrap_or(&Value::Null);
    if let Some(hls) = stream_obj
        .get("hlsPullUrl")
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("http"))
    {
        tiers.push((
            PlayQuality {
                id: "hls:source".to_string(),
                label: "HLS 原始线路".to_string(),
                sort_order: 2,
                codec: None,
            },
            PlayLine {
                line_id: "hls".to_string(),
                url: hls.to_string(),
                format: StreamFormat::Hls,
                codec: None,
                headers: m_hdrs.clone(),
                expires_at_ms: None,
            },
        ));
    }
    if let Some(flv) = stream_obj
        .get("httpPullUrl")
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("http"))
    {
        tiers.push((
            PlayQuality {
                id: "flv:source".to_string(),
                label: "FLV 原始线路".to_string(),
                sort_order: 1,
                codec: None,
            },
            PlayLine {
                line_id: "flv".to_string(),
                url: flv.to_string(),
                format: StreamFormat::Flv,
                codec: None,
                headers: m_hdrs,
                expires_at_ms: None,
            },
        ));
    }
    let nick = data
        .get("anchor")
        .and_then(|a| a.get("nickName").or_else(|| a.get("nickname")))
        .and_then(Value::as_str)
        .unwrap_or(room_id)
        .to_string();
    let title = live_info
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or(&nick)
        .to_string();
    let mut metadata = BTreeMap::new();
    if let Some(cid) = data
        .get("roomInfo")
        .and_then(|r| r.get("roomId"))
        .and_then(|v| {
            v.as_str()
                .map(|s| s.trim().to_string())
                .or_else(|| v.as_i64().map(|n| n.to_string()))
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .filter(|s| !s.is_empty())
    {
        metadata.insert("chatroom_id".to_string(), cid);
    }
    let snap = RoomSnapshot {
        platform_id: "looklive".to_string(),
        room_id: room_id.to_string(),
        title: title.clone(),
        creator_name: nick,
        cover_url: live_info
            .get("liveCoverUrl")
            .or_else(|| live_info.get("cover"))
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("http"))
            .map(ToString::to_string),
        is_live,
        domain: DomainClassifier::classify("音乐", &[title]),
        aspect: AspectProfile::Auto,
        language: Some("zh-CN".to_string()),
        content_rating: ContentRating::General,
        tags: vec!["音乐".to_string()],
        metadata,
    };
    Ok((snap, tiers))
}

pub struct LookLiveAdapter {
    client: Arc<StealthTlsClient>,
    api_origin: String,
}

impl LookLiveAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            api_origin: LOOK_API_ORIGIN.to_string(),
        }
    }

    async fn post_api(&self, path: &str, form_body: &str) -> PrismResult<String> {
        let url = format!("{}{path}", self.api_origin);
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &url,
                &api_headers(),
                Some(Bytes::from(form_body.to_owned())),
                "looklive",
                NetworkMode::Direct,
            )
            .await?;
        if !(200..300).contains(&resp.status) {
            return Err(PrismError::Network(format!(
                "looklive HTTP {}",
                resp.status
            )));
        }
        String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "looklive".to_string(),
            message: format!("api invalid UTF-8: {e}"),
        })
    }

    async fn post_weapi(&self, path: &str, payload: Value) -> PrismResult<String> {
        let url = format!("{}{path}", self.api_origin);
        let body = weapi_form_body(&payload)?;
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &url,
                &api_headers(),
                Some(Bytes::from(body)),
                "looklive",
                NetworkMode::Direct,
            )
            .await?;
        if !(200..300).contains(&resp.status) {
            return Err(PrismError::Network(format!(
                "looklive HTTP {}",
                resp.status
            )));
        }
        String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "looklive".to_string(),
            message: format!("weapi invalid UTF-8: {e}"),
        })
    }

    async fn fetch_room_v3_raw(&self, id: &str) -> PrismResult<String> {
        let api_path = format!("/api/livestream/room/get/v3?liveRoomNo={id}");
        let form = format!("liveRoomNo={id}");
        match self.post_api(&api_path, &form).await {
            Ok(text) if !text.trim().is_empty() && serde_json::from_str::<Value>(&text).is_ok() => {
                Ok(text)
            }
            Ok(_) | Err(_) => {
                self.post_weapi("/weapi/livestream/room/get/v3", json!({ "liveRoomNo": id }))
                    .await
            }
        }
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let id = LookLiveSite.parse_room_id(room_id)?;
        let text = self.fetch_room_v3_raw(&id).await?;
        Ok(parse_room_v3_json(&text, &id)?.0)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let id = LookLiveSite.parse_room_id(room_id)?;
        let text = self.fetch_room_v3_raw(&id).await?;
        let (snap, tiers) = parse_room_v3_json(&text, &id)?;
        if tiers.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "looklive room `{id}` is offline or has no playable stream URLs"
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
            platform_id: "looklive".to_string(),
            room_id: snap.room_id,
            applied_quality_id: applied,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self, page: u32) -> PrismResult<LiveRoomPage> {
        let offset = (page.max(1) - 1) * 20;
        let form = format!("offset={offset}&limit=20");
        let text = self
            .post_api("/api/livestream/homepage/recommend", &form)
            .await?;
        let parse_recommend = |body: &str| -> PrismResult<Vec<RoomSnapshot>> {
            let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
                platform: "looklive".to_string(),
                message: format!("recommend invalid json (len={}): {e}", body.len()),
            })?;
            let rows = root
                .get("data")
                .and_then(|d| {
                    d.get("itemList")
                        .or_else(|| d.get("lives"))
                        .or_else(|| d.get("list"))
                        .or(Some(d))
                })
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            Ok(rows
                .iter()
                .filter_map(|r| parse_card(r.get("liveData").unwrap_or(r)))
                .collect())
        };
        let mut rooms = parse_recommend(&text)?;
        if rooms.is_empty() && page.max(1) == 1 {
            let audio_text = self
                .post_api("/api/livestream/listen/homepage/recommend/list", &form)
                .await?;
            rooms = parse_recommend(&audio_text)?;
        }
        let has_more = rooms.len() >= 20;
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn search_rooms(&self, keyword: &str) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if let Ok(id) = LookLiveSite.parse_room_id(trimmed) {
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
        let id = LookLiveSite.parse_room_id(room_id)?;
        let room_snap = self.fetch_room_detail(&id, None).await?;
        let chatroom_id = room_snap
            .metadata
            .get("chatroom_id")
            .cloned()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                PrismError::StreamUnavailable(format!("looklive room `{id}` missing chatroom id"))
            })?;
        let text = self
            .post_api(
                "/api/livestream/chat/address",
                &format!("liveRoomNo={id}&os=0"),
            )
            .await?;
        let root: Value = serde_json::from_str(&text).map_err(|e| PrismError::Parse {
            platform: "looklive".to_string(),
            message: format!("chat/address invalid json (len={}): {e}", text.len()),
        })?;
        let urls: Vec<String> = root
            .get("data")
            .and_then(|d| d.get("address"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|addr| format!("wss://{addr}/socket.io/1/websocket/"))
                    .collect()
            })
            .unwrap_or_default();
        if urls.is_empty() {
            return Err(PrismError::Parse {
                platform: "looklive".to_string(),
                message: "chat/address returned no endpoints".to_string(),
            });
        }
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), LOOK_ORIGIN.to_string());
        h.insert("referer".to_string(), format!("{LOOK_ORIGIN}/live?id={id}"));
        h.insert("user-agent".to_string(), "Mozilla/5.0".to_string());
        h.insert("x-prism-chatroom-id".to_string(), chatroom_id);
        Ok(DanmakuEndpoint {
            platform_id: "looklive".to_string(),
            room_id: id,
            urls,
            token: String::new(),
            uid: 0,
            buvid: String::new(),
            headers: h,
        })
    }
}

pub struct LookLiveSite;

impl LiveSite for LookLiveSite {
    fn platform_id(&self) -> &'static str {
        "looklive"
    }

    fn display_name(&self) -> &'static str {
        "LOOK 直播"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        if !parsed.host_str()?.eq_ignore_ascii_case("look.163.com") {
            return None;
        }
        let seg = parsed.path_segments()?.find(|s| !s.is_empty())?;
        if !seg.eq_ignore_ascii_case("live") {
            return None;
        }
        let (_, id) = parsed.query_pairs().find(|(k, _)| k == "id")?;
        if is_room_id(&id) {
            Some(id.into_owned())
        } else {
            None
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
            platform: "looklive".to_string(),
            message: format!("invalid looklive room id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weapi_encrypts_and_parses_room_v3() {
        let body = weapi_form_body(&json!({"liveRoomNo": "21623631"})).unwrap();
        assert!(body.starts_with("params="));
        assert!(body.contains("&encSecKey="));
        let room = r#"{"code":200,"data":{"anchor":{"nickname":"歌手"},"live":{"liveStatus":1,"title":"弹唱","liveStream":{"hlsPullUrl":"https://live.126.net/live/00000000000000000000000000000001/playlist.m3u8"}}}}"#;
        let (snap, tiers) = parse_room_v3_json(room, "21623631").unwrap();
        assert!(snap.is_live);
        assert_eq!(tiers[0].1.format, StreamFormat::Hls);
    }

    #[test]
    fn parses_real_room_info_v3_schema() {
        let room = r#"{"code":200,"data":{"roomInfo":{"roomId":462192286,"title":"ASOT电音电台","liveCoverUrl":"https://p2.music.126.net/cover.jpg","liveUrl":{"httpPullUrl":"http://pull0583d674.live.126.net/live/abc.flv","hlsPullUrl":"http://pull0583d674.live.126.net/live/abc/playlist.m3u8"}},"liveStatus":1,"anchor":{"nickName":"Armin van Buuren"}}}"#;
        let (snap, tiers) = parse_room_v3_json(room, "21623631").unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.creator_name, "Armin van Buuren");
        assert_eq!(snap.title, "ASOT电音电台");
        assert_eq!(
            snap.cover_url.as_deref(),
            Some("https://p2.music.126.net/cover.jpg")
        );
        assert_eq!(
            snap.metadata.get("chatroom_id").map(String::as_str),
            Some("462192286")
        );
        assert_eq!(tiers.len(), 2);
        assert_eq!(tiers[0].1.format, StreamFormat::Hls);
        assert_eq!(tiers[1].1.format, StreamFormat::Flv);
    }
}
