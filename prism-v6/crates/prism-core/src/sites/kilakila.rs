//! KilaKila (克拉克拉 / 红豆 Live) adapter: `pcLive/timeline`, `Tg/personalH5`,
//! `LiveRoom/getRoomInfo` (FLV/HLS pull URLs + paid `goldPrice` restriction),
//! and HTML search `/aboutus/serach/kw/{keyword}`.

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

pub const KILAKILA_WEB_BASE: &str = "https://live.kilakila.cn";
pub const KILAKILA_OWNER_BASE: &str = "https://live.hongrenshuo.com.cn";
pub const KILAKILA_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

fn is_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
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
    h.insert("user-agent".to_string(), KILAKILA_UA.to_string());
    h.insert("referer".to_string(), format!("{KILAKILA_WEB_BASE}/"));
    h
}

fn media_headers() -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), KILAKILA_UA.to_string());
    h.insert("referer".to_string(), format!("{KILAKILA_WEB_BASE}/"));
    h
}

fn parse_timeline_card(raw_row: &Value) -> Option<RoomSnapshot> {
    if let Some(kind) = raw_row.get("dataType").and_then(json_i64) {
        if kind != 8 && kind != 2 {
            return None;
        }
    }
    let row = raw_row.get("roomResq").unwrap_or(raw_row);
    let user = raw_row.get("userResp").or_else(|| row.get("userInfo"));
    let uid = row
        .get("uid")
        .or_else(|| user.and_then(|u| u.get("id")))
        .or_else(|| user.and_then(|u| u.get("uid")))
        .and_then(json_str_or_num)?;
    if !is_id(&uid) {
        return None;
    }
    let nick = user
        .and_then(|u| u.get("nickname"))
        .or_else(|| row.get("nickname"))
        .and_then(Value::as_str)
        .unwrap_or(&uid)
        .to_string();
    let title = row
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or(&nick)
        .to_string();
    let status = row.get("status").and_then(json_i64).unwrap_or(0);
    let gold_price = row.get("goldPrice").and_then(json_i64).unwrap_or(0);
    let mut metadata = BTreeMap::new();
    if let Some(bid) = row.get("roomIdStr").and_then(json_str_or_num) {
        metadata.insert("broadcast_id".to_string(), bid);
    }
    if gold_price > 0 {
        metadata.insert("restriction".to_string(), "paid".to_string());
    }
    if let Some(online) = row
        .get("onlineNumber")
        .and_then(json_i64)
        .filter(|&n| n >= 0)
    {
        metadata.insert("online_viewers".to_string(), online.to_string());
    }
    let cover_url = row
        .get("backPic")
        .or_else(|| row.get("defaultBackgroundPicUrl"))
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("http"))
        .map(ToString::to_string);
    Some(RoomSnapshot {
        platform_id: "kilakila".to_string(),
        room_id: uid,
        title: title.clone(),
        creator_name: nick,
        cover_url,
        is_live: status == 4,
        domain: DomainClassifier::classify("语音", &[title]),
        aspect: AspectProfile::AudioOnly,
        language: Some("zh-CN".to_string()),
        content_rating: ContentRating::General,
        tags: vec!["语音".to_string()],
        metadata,
    })
}

/// Parses `Tg/personalH5?uid=...` JSON (`{ code, data: { userResp, liveCard } }`).
pub fn parse_profile_json(body: &str, uid: &str) -> PrismResult<(RoomSnapshot, Option<String>)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "kilakila".to_string(),
        message: format!("personalH5 invalid json: {e}"),
    })?;
    let code = root.get("code").and_then(json_i64).unwrap_or(-1);
    if code == 1013 {
        return Err(PrismError::NotFound(format!(
            "kilakila anchor `{uid}` not found"
        )));
    }
    if code != 200 {
        return Err(PrismError::Parse {
            platform: "kilakila".to_string(),
            message: format!("personalH5 rejected with code={code}"),
        });
    }
    let data = root.get("data").ok_or_else(|| PrismError::Parse {
        platform: "kilakila".to_string(),
        message: "personalH5 missing data".to_string(),
    })?;
    let user = data.get("userResp").unwrap_or(&Value::Null);
    let nick = user
        .get("nickname")
        .and_then(Value::as_str)
        .unwrap_or(uid)
        .to_string();
    let avatar = user
        .get("headPortraitUrl")
        .or_else(|| user.get("headPortrait"))
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("http"))
        .map(ToString::to_string);

    if let Some(card) = data.get("liveCard").and_then(Value::as_object) {
        let is_routing_only = card
            .keys()
            .all(|k| k == "roomSourceType" || k == "recommendSource");
        if !is_routing_only {
            let card_val = Value::Object(card.clone());
            let mut merged = serde_json::json!({
                "roomResq": card_val,
                "userResp": user,
            });
            if let Some(obj) = merged.as_object_mut() {
                if let Some(r) = obj.get_mut("roomResq").and_then(Value::as_object_mut) {
                    r.entry("uid".to_string())
                        .or_insert_with(|| Value::String(uid.to_string()));
                }
            }
            if let Some(mut snap) = parse_timeline_card(&merged) {
                snap.room_id = uid.to_string();
                let bid = snap.metadata.get("broadcast_id").cloned();
                return Ok((snap, bid));
            }
        }
    }

    Ok((
        RoomSnapshot {
            platform_id: "kilakila".to_string(),
            room_id: uid.to_string(),
            title: String::new(),
            creator_name: nick,
            cover_url: avatar,
            is_live: false,
            domain: DomainClassifier::classify("语音", &[]),
            aspect: AspectProfile::AudioOnly,
            language: Some("zh-CN".to_string()),
            content_rating: ContentRating::General,
            tags: vec!["语音".to_string()],
            metadata: BTreeMap::new(),
        },
        None,
    ))
}

/// Parses `LiveRoom/getRoomInfo?roomId=...` JSON (`flvPlayUrl` / `hlsPlayUrl`; never reads `pushFlow`).
pub fn parse_room_info_json(
    body: &str,
    bid: &str,
    uid: &str,
) -> PrismResult<Vec<(PlayQuality, PlayLine)>> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "kilakila".to_string(),
        message: format!("getRoomInfo invalid json: {e}"),
    })?;
    let header = root.get("h").unwrap_or(&Value::Null);
    let code = header.get("code").and_then(json_i64).unwrap_or(-1);
    if code == 5201 {
        return Err(PrismError::NotFound(format!(
            "kilakila broadcast `{bid}` not found"
        )));
    }
    if code == 5966 {
        return Err(PrismError::StreamUnavailable(format!(
            "kilakila broadcast `{bid}` is a historical replay"
        )));
    }
    if code != 200 || header.get("success").and_then(Value::as_bool) != Some(true) {
        return Err(PrismError::Parse {
            platform: "kilakila".to_string(),
            message: format!("getRoomInfo rejected with h.code={code}"),
        });
    }
    let b = root.get("b").unwrap_or(&Value::Null);
    if b.get("goldPrice").and_then(json_i64).unwrap_or(0) > 0 {
        return Err(PrismError::StreamUnavailable(format!(
            "kilakila room `{uid}` is a paid broadcast"
        )));
    }
    if b.get("status").and_then(json_i64) != Some(4) {
        return Err(PrismError::StreamUnavailable(format!(
            "kilakila room `{uid}` is not currently live"
        )));
    }
    let m_hdrs = media_headers();
    let mut tiers = Vec::new();
    for (key, qid, label, fmt, sort) in [
        ("flvPlayUrl", "flv", "FLV", StreamFormat::Flv, 2),
        ("hlsPlayUrl", "hls", "HLS", StreamFormat::Hls, 1),
    ] {
        if let Some(u) = b
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("https://"))
        {
            if let Ok(parsed) = url::Url::parse(u) {
                let host_ok = parsed
                    .host_str()
                    .is_some_and(|h| h.eq_ignore_ascii_case("pull.live.hongrenshuo.com.cn"));
                if !host_ok {
                    continue;
                }
            } else {
                continue;
            }
            tiers.push((
                PlayQuality {
                    id: qid.to_string(),
                    label: label.to_string(),
                    sort_order: sort,
                    codec: None,
                },
                PlayLine {
                    line_id: qid.to_string(),
                    url: u.to_string(),
                    format: fmt,
                    codec: None,
                    headers: m_hdrs.clone(),
                    expires_at_ms: None,
                },
            ));
        }
    }
    if tiers.is_empty() {
        return Err(PrismError::StreamUnavailable(format!(
            "kilakila room `{uid}` has no playable pull URLs"
        )));
    }
    Ok(tiers)
}

pub struct KilakilaAdapter {
    client: Arc<StealthTlsClient>,
    web_base: String,
    owner_base: String,
}

impl KilakilaAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            web_base: KILAKILA_WEB_BASE.to_string(),
            owner_base: KILAKILA_OWNER_BASE.to_string(),
        }
    }

    async fn fetch_profile_raw(&self, uid: &str) -> PrismResult<(RoomSnapshot, Option<String>)> {
        let url = format!("{}/Tg/personalH5?uid={uid}", self.owner_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "kilakila",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8_lossy(&resp.body);
        parse_profile_json(&text, uid)
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let uid = KilakilaSite.parse_room_id(room_id)?;
        Ok(self.fetch_profile_raw(&uid).await?.0)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let uid = KilakilaSite.parse_room_id(room_id)?;
        let (snap, bid_opt) = self.fetch_profile_raw(&uid).await?;
        let bid = bid_opt.ok_or_else(|| {
            PrismError::StreamUnavailable(format!("kilakila anchor `{uid}` has no live broadcast"))
        })?;
        let url = format!("{}/LiveRoom/getRoomInfo?roomId={bid}", self.web_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "kilakila",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8_lossy(&resp.body);
        let tiers = parse_room_info_json(&text, &bid, &uid)?;
        let qualities: Vec<PlayQuality> = tiers.iter().map(|(q, _)| q.clone()).collect();
        let selected = quality_id
            .and_then(|qid| tiers.iter().find(|(q, _)| q.id == qid))
            .or_else(|| tiers.first());
        let (applied, lines) = match selected {
            Some((q, l)) => (q.id.clone(), vec![l.clone()]),
            None => (String::new(), vec![]),
        };
        Ok(PlayResolution {
            platform_id: "kilakila".to_string(),
            room_id: snap.room_id,
            applied_quality_id: applied,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self, page: u32, page_size: u32) -> PrismResult<LiveRoomPage> {
        let p = page.max(1);
        let size = page_size.clamp(1, 50);
        let url = format!(
            "{}/pcLive/timeline?tag=0&type=0&genderType=0&pageNo={p}&pageSize={size}",
            self.web_base
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "kilakila",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "kilakila".to_string(),
            message: format!("timeline invalid json: {e}"),
        })?;
        let rows = root
            .get("data")
            .and_then(|d| d.get("body"))
            .and_then(|b| b.get("b"))
            .or_else(|| root.get("b"))
            .and_then(|b| b.get("data"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = rows.iter().filter_map(parse_timeline_card).collect();
        let has_more = rooms.len() >= usize::try_from(size).unwrap_or(10);
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn search_rooms(&self, keyword: &str, page: u32) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            return Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            });
        }
        let clipped: String = trimmed.chars().take(60).collect();
        let p = page.max(1);
        let url = if p > 1 {
            format!(
                "{}/aboutus/serach/kw/{}/p/{p}",
                self.web_base,
                percent_encode_component(&clipped)
            )
        } else {
            format!(
                "{}/aboutus/serach/kw/{}",
                self.web_base,
                percent_encode_component(&clipped)
            )
        };
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "kilakila",
                NetworkMode::Direct,
            )
            .await?;
        let html = String::from_utf8_lossy(&resp.body);
        let mut rooms = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for chunk in html.split("href=\"/zhubo/").skip(1) {
            let Some(end_q) = chunk.find('"') else {
                continue;
            };
            let uid = chunk[..end_q].trim();
            if !is_id(uid) || !seen.insert(uid.to_string()) {
                continue;
            }
            let nick = chunk
                .split("anchor-name")
                .nth(1)
                .and_then(|s| s.split('>').nth(1))
                .and_then(|s| s.split('<').next())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(uid)
                .to_string();
            rooms.push(RoomSnapshot {
                platform_id: "kilakila".to_string(),
                room_id: uid.to_string(),
                title: nick.clone(),
                creator_name: nick,
                cover_url: None,
                is_live: false,
                domain: DomainClassifier::classify("语音", &[]),
                aspect: AspectProfile::AudioOnly,
                language: Some("zh-CN".to_string()),
                content_rating: ContentRating::General,
                tags: vec!["语音".to_string()],
                metadata: BTreeMap::new(),
            });
        }
        let has_more = !rooms.is_empty();
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let uid = KilakilaSite.parse_room_id(room_id)?;
        let (_, bid_opt) = self.fetch_profile_raw(&uid).await?;
        let bid = bid_opt.unwrap_or(uid);
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), KILAKILA_WEB_BASE.to_string());
        h.insert("user-agent".to_string(), KILAKILA_UA.to_string());
        Ok(DanmakuEndpoint {
            platform_id: "kilakila".to_string(),
            room_id: bid.clone(),
            urls: vec![format!(
                "wss://wim.hongrenshuo.com.cn/socket.io/?roomId={bid}&appId=111&clientType=1&EIO=3&transport=websocket"
            )],
            token: String::new(),
            uid: 0,
            buvid: String::new(),
            headers: h,
        })
    }
}

pub struct KilakilaSite;

impl LiveSite for KilakilaSite {
    fn platform_id(&self) -> &'static str {
        "kilakila"
    }

    fn display_name(&self) -> &'static str {
        "克拉克拉"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if !matches!(
            host.as_str(),
            "live.kilakila.cn" | "www.hongdoufm.com" | "live.hongrenshuo.com.cn"
        ) {
            return None;
        }
        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["zhubo", id, ..] | ["room", id, ..] if is_id(id) => Some((*id).to_string()),
            ["index", "roomuser", "uid", id, ..] if is_id(id) => Some((*id).to_string()),
            _ => None,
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
            platform: "kilakila".to_string(),
            message: format!("invalid kilakila id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kilakila_urls_and_timeline_card() {
        assert_eq!(
            KilakilaSite.try_parse_url("https://live.kilakila.cn/zhubo/123456"),
            Some("123456".to_string())
        );
        let row = serde_json::json!({
            "uid": "123456",
            "roomIdStr": "999",
            "title": "晚安电台",
            "status": 4,
            "goldPrice": 100,
            "userInfo": {"nickname": "CV甲"}
        });
        let snap = parse_timeline_card(&row).unwrap();
        assert!(snap.is_live);
        assert_eq!(
            snap.metadata.get("restriction").map(String::as_str),
            Some("paid")
        );

        let prof_json = r#"{"code":200,"data":{"userResp":{"nickname":"西西子衿","headPortraitUrl":"https://img.hongrenshuo.com.cn/a.png"},"liveCard":{"roomIdStr":"2300951110451462285","uid":3140918571053,"title":"电台","status":4,"goldPrice":0,"onlineNumber":18}}}"#;
        let (prof_snap, bid) = parse_profile_json(prof_json, "3140918571053").unwrap();
        assert!(prof_snap.is_live);
        assert_eq!(bid.as_deref(), Some("2300951110451462285"));
        assert_eq!(prof_snap.creator_name, "西西子衿");

        let info_json = r#"{"h":{"code":200,"success":true},"b":{"roomIdStr":"2300951110451462285","uid":3140918571053,"status":4,"goldPrice":0,"flvPlayUrl":"https://pull.live.hongrenshuo.com.cn/hrs/2300951110451462285.flv?auth_key=1-0-0-abc","hlsPlayUrl":"https://pull.live.hongrenshuo.com.cn/hrs/2300951110451462285.m3u8?auth_key=1-0-0-abc"}}"#;
        let tiers =
            parse_room_info_json(info_json, "2300951110451462285", "3140918571053").unwrap();
        assert_eq!(tiers.len(), 2);
        assert_eq!(tiers[0].0.id, "flv");
        assert_eq!(tiers[1].0.id, "hls");
    }
}
