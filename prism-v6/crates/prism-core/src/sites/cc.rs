//! NetEase CC (网易CC直播) adapter: `api/category/live`, `search/anchor`,
//! `activitylives` + `live/channel`, `vapi.cc.163.com/video_play_url`, and WebLink WS endpoint.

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

pub const CC_ORIGIN: &str = "https://cc.163.com";
pub const CC_API_BASE: &str = "https://api.cc.163.com";
pub const CC_VAPI_BASE: &str = "https://vapi.cc.163.com";
pub const CC_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

fn is_ccid(s: &str) -> bool {
    !s.is_empty() && s.len() <= 16 && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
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

fn normalize_img(v: Option<&Value>) -> Option<String> {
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

fn api_headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), CC_USER_AGENT.to_string());
    h.insert("referer".to_string(), format!("{CC_ORIGIN}/"));
    h
}

fn media_headers(room_id: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), CC_USER_AGENT.to_string());
    h.insert("origin".to_string(), CC_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{CC_ORIGIN}/{room_id}/"));
    h
}

fn parse_card(item: &Value) -> Option<RoomSnapshot> {
    let id = item
        .get("cuteid")
        .or_else(|| item.get("ccid"))
        .and_then(json_str_or_num)?;
    if !is_ccid(&id) {
        return None;
    }
    let title = item
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let nick = item
        .get("nickname")
        .and_then(Value::as_str)
        .unwrap_or(&id)
        .to_string();
    let area = item
        .get("gamename")
        .or_else(|| item.get("game_name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let is_live = item
        .get("status")
        .and_then(json_i64)
        .map(|s| s == 1)
        .unwrap_or(true);
    let mut metadata = BTreeMap::new();
    if title.trim_start().starts_with("【重播】") {
        metadata.insert("is_replay".to_string(), "true".to_string());
    }
    if let Some(cid) = item
        .get("channel_id")
        .or_else(|| item.get("cid"))
        .and_then(json_i64)
    {
        metadata.insert("channel_id".to_string(), cid.to_string());
    }
    if let Some(rid) = item
        .get("room_id")
        .or_else(|| item.get("roomid"))
        .and_then(json_i64)
    {
        metadata.insert("internal_room_id".to_string(), rid.to_string());
    }
    if let Some(gt) = item.get("gametype").and_then(json_i64) {
        metadata.insert("game_type".to_string(), gt.to_string());
    }
    if let Some(uid) = item.get("uid").and_then(json_i64) {
        metadata.insert("anchor_id".to_string(), uid.to_string());
    }
    Some(RoomSnapshot {
        platform_id: "cc".to_string(),
        room_id: id,
        title: title.clone(),
        creator_name: nick,
        cover_url: normalize_img(item.get("cover")).or_else(|| normalize_img(item.get("poster"))),
        is_live,
        domain: DomainClassifier::classify(area, &[title]),
        aspect: AspectProfile::Landscape16x9,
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

pub fn parse_video_play_url(
    body: &str,
    room_id: &str,
) -> PrismResult<(Vec<PlayQuality>, String, Vec<PlayLine>)> {
    let data: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "cc".to_string(),
        message: format!("video_play_url invalid json: {e}"),
    })?;
    let names = data.get("vbrname_mapping").and_then(Value::as_object);
    let mut codes: Vec<String> = data
        .get("vbrname_list")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let applied = data
        .get("vbrname_sel")
        .or_else(|| data.get("pc_vbr_sel"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if codes.is_empty() && !applied.is_empty() {
        codes.push(applied.clone());
    }
    if codes.is_empty() {
        if let Some(m) = names {
            codes.extend(m.keys().cloned());
        }
    }
    let total = codes.len() as i32;
    let qualities: Vec<PlayQuality> = codes
        .into_iter()
        .enumerate()
        .map(|(idx, code)| {
            let label = if code == "original" {
                "原画".to_string()
            } else {
                names
                    .and_then(|m| m.get(&code))
                    .and_then(Value::as_str)
                    .unwrap_or(&code)
                    .to_string()
            };
            PlayQuality {
                id: code,
                label,
                sort_order: total - idx as i32,
                codec: None,
            }
        })
        .collect();
    let m_hdrs = media_headers(room_id);
    let mut lines = Vec::new();
    for (url_key, cdn_key) in [("videourl", "cdn_sel"), ("bakvideourl", "bakcdn_sel")] {
        if let Some(u) = data
            .get(url_key)
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("http"))
        {
            let fmt = if u.to_ascii_lowercase().contains(".m3u8") {
                StreamFormat::Hls
            } else {
                StreamFormat::Flv
            };
            let cdn = data
                .get(cdn_key)
                .and_then(Value::as_str)
                .unwrap_or("cc")
                .to_string();
            lines.push(PlayLine {
                line_id: cdn,
                url: u.to_string(),
                format: fmt,
                codec: None,
                headers: m_hdrs.clone(),
                expires_at_ms: None,
            });
        }
    }
    Ok((qualities, applied, lines))
}

pub struct CcAdapter {
    client: Arc<StealthTlsClient>,
    web_base: String,
    api_base: String,
    vapi_base: String,
}

impl CcAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            web_base: CC_ORIGIN.to_string(),
            api_base: CC_API_BASE.to_string(),
            vapi_base: CC_VAPI_BASE.to_string(),
        }
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let ccid = CcSite.parse_room_id(room_id)?;
        let lives_url = format!(
            "{}/v1/activitylives/anchor/lives?anchor_ccid={ccid}",
            self.api_base
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &lives_url,
                &api_headers(),
                None,
                "cc",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "cc".to_string(),
            message: format!("activitylives invalid json: {e}"),
        })?;
        let channel = root
            .get("data")
            .and_then(|d| d.get(&ccid))
            .and_then(|e| e.get("channel_id"))
            .and_then(json_str_or_num);

        if let Some(cid) = channel {
            let ch_url = format!("{}/live/channel/?channelids={cid}", self.web_base);
            let ch_resp = self
                .client
                .send_request_full(
                    Method::GET,
                    &ch_url,
                    &api_headers(),
                    None,
                    "cc",
                    NetworkMode::Direct,
                )
                .await?;
            let ch_root: Value =
                serde_json::from_slice(&ch_resp.body).map_err(|e| PrismError::Parse {
                    platform: "cc".to_string(),
                    message: format!("live/channel invalid json: {e}"),
                })?;
            if let Some(row) = ch_root
                .get("data")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
            {
                if row.get("nolive").and_then(json_i64) != Some(1) {
                    if let Some(mut snap) = parse_card(row) {
                        snap.room_id = ccid;
                        return Ok(snap);
                    }
                }
            }
        }

        // Offline / unknown fallback via __NEXT_DATA__
        let page_url = format!(
            "{}/{ccid}/?open=blizzardtv&from=8382&platform=ds",
            self.web_base
        );
        let page_resp = self
            .client
            .send_request_full(
                Method::GET,
                &page_url,
                &api_headers(),
                None,
                "cc",
                NetworkMode::Direct,
            )
            .await?;
        let html = String::from_utf8_lossy(&page_resp.body);
        if let Some(start) = html.find(r#"<script id="__NEXT_DATA__""#) {
            if let Some(gt) = html[start..].find('>') {
                let inner = &html[start + gt + 1..];
                if let Some(end) = inner.find("</script>") {
                    if let Ok(nd) = serde_json::from_str::<Value>(&inner[..end]) {
                        let info = &nd["props"]["pageProps"]["roomInfoInitData"];
                        if info.get("code").and_then(json_i64) == Some(404) {
                            return Err(PrismError::NotFound(format!(
                                "cc room `{ccid}` not found"
                            )));
                        }
                        let nick = info["micfirst"]["nickname"]
                            .as_str()
                            .or_else(|| info["nickname"].as_str())
                            .unwrap_or(&ccid)
                            .to_string();
                        let title = info["live_title"]
                            .as_str()
                            .or_else(|| info["live"]["title"].as_str())
                            .unwrap_or("")
                            .to_string();
                        return Ok(RoomSnapshot {
                            platform_id: "cc".to_string(),
                            room_id: ccid,
                            title,
                            creator_name: nick,
                            cover_url: normalize_img(info["micfirst"].get("purl")),
                            is_live: false,
                            domain: DomainClassifier::classify("", &[]),
                            aspect: AspectProfile::Landscape16x9,
                            language: Some("zh-CN".to_string()),
                            content_rating: ContentRating::General,
                            tags: vec![],
                            metadata: BTreeMap::new(),
                        });
                    }
                }
            }
        }
        Ok(RoomSnapshot {
            platform_id: "cc".to_string(),
            room_id: ccid.clone(),
            title: String::new(),
            creator_name: ccid,
            cover_url: None,
            is_live: false,
            domain: DomainClassifier::classify("", &[]),
            aspect: AspectProfile::Landscape16x9,
            language: Some("zh-CN".to_string()),
            content_rating: ContentRating::General,
            tags: vec![],
            metadata: BTreeMap::new(),
        })
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let ccid = CcSite.parse_room_id(room_id)?;
        let url = match quality_id {
            Some(q) if !q.trim().is_empty() => format!(
                "{}/video_play_url/{ccid}?vbrname={}",
                self.vapi_base,
                percent_encode_component(q.trim())
            ),
            _ => format!("{}/video_play_url/{ccid}", self.vapi_base),
        };
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &api_headers(),
                None,
                "cc",
                NetworkMode::Direct,
            )
            .await?;
        if resp.status == 404 || resp.status == 410 {
            return Err(PrismError::StreamUnavailable(format!(
                "cc room `{ccid}` is offline"
            )));
        }
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "cc".to_string(),
            message: format!("video_play_url invalid UTF-8: {e}"),
        })?;
        let (qualities, applied, lines) = parse_video_play_url(&text, &ccid)?;
        if lines.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "cc room `{ccid}` returned no playable stream lines"
            )));
        }
        Ok(PlayResolution {
            platform_id: "cc".to_string(),
            room_id: ccid,
            applied_quality_id: applied,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self, page: u32, page_size: u32) -> PrismResult<LiveRoomPage> {
        let size = page_size.clamp(1, 100);
        let start = (page.max(1) - 1) * size;
        let url = format!(
            "{}/api/category/live/?format=json&start={start}&size={size}",
            self.web_base
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &api_headers(),
                None,
                "cc",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "cc".to_string(),
            message: format!("category/live invalid json: {e}"),
        })?;
        let rows = root
            .get("lives")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = rows.iter().filter_map(parse_card).collect();
        let has_more = rooms.len() >= usize::try_from(size).unwrap_or(20);
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn search_rooms(
        &self,
        keyword: &str,
        page: u32,
        page_size: u32,
    ) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            return Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            });
        }
        let url = format!(
            "{}/search/anchor/?query={}&size={}&page={}",
            self.web_base,
            percent_encode_component(trimmed),
            page_size.clamp(1, 50),
            page.max(1)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &api_headers(),
                None,
                "cc",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "cc".to_string(),
            message: format!("search/anchor invalid json: {e}"),
        })?;
        let rows = root
            .get("webcc_anchor")
            .and_then(|a| a.get("result"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = rows.iter().filter_map(parse_card).collect();
        let has_more = !rooms.is_empty();
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let snap = self.fetch_room_detail(room_id, cookie).await?;
        let cid = snap.metadata.get("channel_id").cloned().unwrap_or_default();
        let rid = snap
            .metadata
            .get("internal_room_id")
            .cloned()
            .unwrap_or_default();
        let gt = snap
            .metadata
            .get("game_type")
            .cloned()
            .unwrap_or_else(|| "0".to_string());
        let anchor_id = snap
            .metadata
            .get("anchor_id")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        if cid.is_empty() || rid.is_empty() {
            return Err(PrismError::Parse {
                platform: "cc".to_string(),
                message: format!(
                    "cc room `{}` missing channel_id/room_id for danmaku",
                    snap.room_id
                ),
            });
        }
        let mut h = BTreeMap::new();
        h.insert("Origin".to_string(), CC_ORIGIN.to_string());
        h.insert("User-Agent".to_string(), CC_USER_AGENT.to_string());
        h.insert("x-prism-cc-cid".to_string(), cid.clone());
        h.insert("x-prism-cc-gametype".to_string(), gt.clone());
        h.insert("x-prism-cc-anchor".to_string(), anchor_id.to_string());
        Ok(DanmakuEndpoint {
            platform_id: "cc".to_string(),
            room_id: rid.clone(),
            urls: vec!["wss://weblink.cc.163.com/".to_string()],
            token: format!("{rid}:{cid}:{gt}"),
            uid: anchor_id,
            buvid: snap.room_id,
            headers: h,
        })
    }
}

pub struct CcSite;

impl LiveSite for CcSite {
    fn platform_id(&self) -> &'static str {
        "cc"
    }

    fn display_name(&self) -> &'static str {
        "网易CC直播"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        if !parsed.host_str()?.eq_ignore_ascii_case("cc.163.com") {
            return None;
        }
        let seg = parsed.path_segments()?.find(|s| !s.is_empty())?;
        if is_ccid(seg) {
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
        if is_ccid(trimmed) {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "cc".to_string(),
            message: format!("invalid cc room id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cc_video_play_url_tiers() {
        let json = r#"{
            "vbrname_sel": "original",
            "vbrname_list": ["original", "ultra", "high"],
            "vbrname_mapping": {"ultra": "超清", "high": "高清"},
            "videourl": "https://cdn1.cc.163.com/live/1.flv?auth_key=1800000000-0-0-a",
            "cdn_sel": "ali",
            "bakvideourl": "https://cdn2.cc.163.com/live/1.flv?auth_key=1800000000-0-0-b",
            "bakcdn_sel": "ks"
        }"#;
        let (qs, applied, lines) = parse_video_play_url(json, "12345").unwrap();
        assert_eq!(applied, "original");
        assert_eq!(qs.len(), 3);
        assert_eq!(qs[0].label, "原画");
        assert_eq!(lines.len(), 2);
    }
}
