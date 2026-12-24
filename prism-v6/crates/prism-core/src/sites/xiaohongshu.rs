//! Xiaohongshu (小红书直播) adapter: share-page `window.__INITIAL_STATE__` hydration
//! parser preserving `monetizeType` / `joinLimitTypes` restrictions and H.264/H.265 pull URLs.
//! Note: no public directory, search, or danmaku endpoint exists anonymously.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::Value;

use crate::{DomainClassifier, LiveSite};

pub const XHS_ORIGIN: &str = "https://www.xiaohongshu.com";
pub const XHS_UA: &str =
    "Mozilla/5.0 (Linux; Android 11) AppleWebKit/537.36 Chrome/87.0.4280.141 Mobile Safari/537.36";

fn is_room_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 20 && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
}

fn headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), XHS_UA.to_string());
    h.insert("referer".to_string(), format!("{XHS_ORIGIN}/"));
    h
}

fn media_headers() -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), XHS_UA.to_string());
    h.insert("referer".to_string(), format!("{XHS_ORIGIN}/"));
    h
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn parse_hydration_json(html: &str) -> PrismResult<Value> {
    let marker = "window.__INITIAL_STATE__=";
    let pos = html.find(marker).ok_or_else(|| PrismError::Parse {
        platform: "xiaohongshu".to_string(),
        message: "share page missing window.__INITIAL_STATE__=".to_string(),
    })?;
    let rest = &html[pos + marker.len()..];
    let end = rest.find("</script>").unwrap_or(rest.len());
    let raw = rest[..end].trim().trim_end_matches(';').trim();
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        let ch = raw[i..].chars().next().unwrap_or('\0');
        let b = bytes[i];
        if in_str {
            out.push(ch);
            if b == b'\\' && i + 1 < bytes.len() {
                i += ch.len_utf8();
                let next_ch = raw[i..].chars().next().unwrap_or('\0');
                out.push(next_ch);
                i += next_ch.len_utf8();
                continue;
            }
            if b == b'"' {
                in_str = false;
            }
            i += ch.len_utf8();
            continue;
        }
        if b == b'"' {
            in_str = true;
            out.push('"');
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(b"undefined") {
            out.push_str("null");
            i += 9;
            continue;
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    serde_json::from_str(&out).map_err(|e| PrismError::Parse {
        platform: "xiaohongshu".to_string(),
        message: format!("hydration state invalid json: {e}"),
    })
}

type XhsParsedShare = (RoomSnapshot, Vec<(PlayQuality, Vec<PlayLine>)>);

pub fn parse_share_page(html: &str, room_id: &str) -> PrismResult<XhsParsedShare> {
    let state = parse_hydration_json(html)?;
    let ls = state.get("liveStream").ok_or_else(|| PrismError::Parse {
        platform: "xiaohongshu".to_string(),
        message: "hydration state missing liveStream".to_string(),
    })?;
    if ls.get("pageStatus").and_then(Value::as_str) == Some("error") {
        return Err(PrismError::NotFound(format!(
            "xiaohongshu room `{room_id}` not found"
        )));
    }
    let data = ls.get("roomData").unwrap_or(&Value::Null);
    let info = data.get("roomInfo").unwrap_or(&Value::Null);
    let host = data.get("hostInfo").unwrap_or(&Value::Null);
    let status = info.get("status").and_then(json_i64).unwrap_or(0);
    let is_live = status == 2;
    let paid = info.get("monetizeType").and_then(json_i64).unwrap_or(0);
    let limits: Vec<i64> = match info.get("joinLimitTypes") {
        Some(Value::Array(arr)) => arr.iter().filter_map(json_i64).collect(),
        Some(Value::String(s)) => serde_json::from_str::<Value>(s)
            .ok()
            .and_then(|v| v.as_array().cloned())
            .map(|a| a.iter().filter_map(json_i64).collect())
            .unwrap_or_default(),
        _ => vec![],
    };
    let mut metadata = BTreeMap::new();
    let restriction = if paid != 0 {
        Some("paid")
    } else if limits.contains(&1) || limits.contains(&2) {
        Some("private")
    } else if limits.contains(&4) {
        Some("region_blocked")
    } else if limits.iter().any(|k| *k != 0) {
        Some("restricted")
    } else {
        None
    };
    if let Some(r) = restriction {
        metadata.insert("restriction".to_string(), r.to_string());
    }
    let title = info
        .get("roomTitle")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let creator_name = host
        .get("nickName")
        .and_then(Value::as_str)
        .unwrap_or(room_id)
        .to_string();
    let cover_url = info
        .get("roomCover")
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("http"))
        .map(ToString::to_string);
    let snap = RoomSnapshot {
        platform_id: "xiaohongshu".to_string(),
        room_id: room_id.to_string(),
        title: title.clone(),
        creator_name,
        cover_url,
        is_live,
        domain: DomainClassifier::classify("", &[title]),
        aspect: AspectProfile::Portrait9x16,
        language: Some("zh-CN".to_string()),
        content_rating: ContentRating::General,
        tags: vec![],
        metadata,
    };

    let mut tiers_map: BTreeMap<String, (PlayQuality, Vec<PlayLine>)> = BTreeMap::new();
    if is_live && restriction.is_none() {
        let pull_val: Value = match info.get("pullConfig") {
            Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
            Some(v) => v.clone(),
            None => Value::Null,
        };
        let m_hdrs = media_headers();
        for (codec_key, codec_norm) in [("h264", "avc"), ("h265", "hevc")] {
            let Some(rows) = pull_val.get(codec_key).and_then(Value::as_array) else {
                continue;
            };
            for row in rows {
                let Some(url) = row
                    .get("master_url")
                    .and_then(Value::as_str)
                    .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
                else {
                    continue;
                };
                let qid = row
                    .get("quality_type")
                    .and_then(Value::as_str)
                    .unwrap_or("HD")
                    .to_string();
                let label = row
                    .get("quality_type_name")
                    .and_then(Value::as_str)
                    .unwrap_or(&qid)
                    .to_string();
                let fmt = if url.to_ascii_lowercase().contains(".m3u8") {
                    StreamFormat::Hls
                } else {
                    StreamFormat::Flv
                };
                let line_id = url::Url::parse(url)
                    .ok()
                    .and_then(|u| u.host_str().map(ToString::to_string))
                    .unwrap_or_else(|| codec_key.to_string());
                let entry = tiers_map.entry(qid.clone()).or_insert_with(|| {
                    (
                        PlayQuality {
                            id: qid,
                            label,
                            sort_order: 100,
                            codec: Some(codec_norm.to_string()),
                        },
                        Vec::new(),
                    )
                });
                entry.1.push(PlayLine {
                    line_id: format!("{line_id}:{codec_norm}"),
                    url: url.to_string(),
                    format: fmt,
                    codec: Some(codec_norm.to_string()),
                    headers: m_hdrs.clone(),
                    expires_at_ms: None,
                });
            }
        }
    }
    Ok((snap, tiers_map.into_values().collect()))
}

pub struct XiaohongshuAdapter {
    client: Arc<StealthTlsClient>,
    origin_base: String,
}

impl XiaohongshuAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            origin_base: XHS_ORIGIN.to_string(),
        }
    }

    async fn fetch_share(
        &self,
        room_id: &str,
    ) -> PrismResult<(RoomSnapshot, Vec<(PlayQuality, Vec<PlayLine>)>)> {
        let id = XiaohongshuSite.parse_room_id(room_id)?;
        let url = format!("{}/livestream/{id}", self.origin_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "xiaohongshu",
                NetworkMode::Direct,
            )
            .await?;
        if resp.status == 404 {
            return Err(PrismError::NotFound(format!(
                "xiaohongshu room `{id}` not found"
            )));
        }
        if matches!(resp.status, 401 | 403 | 406) {
            return Err(PrismError::SecurityPolicy(format!(
                "xiaohongshu share page blocked: HTTP {}",
                resp.status
            )));
        }
        let html = String::from_utf8_lossy(&resp.body);
        parse_share_page(&html, &id)
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        Ok(self.fetch_share(room_id).await?.0)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let (snap, tiers) = self.fetch_share(room_id).await?;
        if let Some(r) = snap.metadata.get("restriction") {
            return Err(PrismError::StreamUnavailable(format!(
                "xiaohongshu room `{}` is restricted ({r})",
                snap.room_id
            )));
        }
        if !snap.is_live || tiers.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "xiaohongshu room `{}` is offline or has no public streams",
                snap.room_id
            )));
        }
        let qualities: Vec<PlayQuality> = tiers.iter().map(|(q, _)| q.clone()).collect();
        let selected = quality_id
            .and_then(|qid| tiers.iter().find(|(q, _)| q.id == qid))
            .or_else(|| tiers.first());
        let (applied, lines) = match selected {
            Some((q, l)) => (q.id.clone(), l.clone()),
            None => (String::new(), vec![]),
        };
        Ok(PlayResolution {
            platform_id: "xiaohongshu".to_string(),
            room_id: snap.room_id,
            applied_quality_id: applied,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self) -> PrismResult<LiveRoomPage> {
        Ok(LiveRoomPage {
            rooms: vec![],
            has_more: false,
        })
    }

    pub async fn search_rooms(&self, keyword: &str) -> PrismResult<LiveRoomPage> {
        if let Ok(id) = XiaohongshuSite.parse_room_id(keyword) {
            if let Ok(snap) = self.fetch_room_detail(&id, None).await {
                return Ok(LiveRoomPage {
                    rooms: vec![snap],
                    has_more: false,
                });
            }
        }
        Ok(LiveRoomPage {
            rooms: vec![],
            has_more: false,
        })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let id = XiaohongshuSite.parse_room_id(room_id)?;
        let ck = cookie.map(str::trim).unwrap_or("");
        if ck.is_empty() {
            return Err(PrismError::NeedsLogin(
                "xiaohongshu danmaku (RWP) requires guest visitor identity cookie".to_string(),
            ));
        }
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), XHS_ORIGIN.to_string());
        h.insert("user-agent".to_string(), XHS_UA.to_string());
        h.insert("cookie".to_string(), ck.to_string());
        Ok(DanmakuEndpoint {
            platform_id: "xiaohongshu".to_string(),
            room_id: id,
            urls: vec!["wss://apppush-rws.xiaohongshu.com/rwp".to_string()],
            token: String::new(),
            uid: 0,
            buvid: String::new(),
            headers: h,
        })
    }
}

pub struct XiaohongshuSite;

impl LiveSite for XiaohongshuSite {
    fn platform_id(&self) -> &'static str {
        "xiaohongshu"
    }

    fn display_name(&self) -> &'static str {
        "小红书直播"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "www.xiaohongshu.com" && host != "xiaohongshu.com" {
            return None;
        }
        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["livestream", id, ..] if is_room_id(id) => Some((*id).to_string()),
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
            platform: "xiaohongshu".to_string(),
            message: format!("invalid xiaohongshu room id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_xhs_share_hydration_and_restrictions() {
        let html = r#"<script>window.__INITIAL_STATE__={"liveStream":{"pageStatus":"success","liveStatus":"success","roomData":{"roomInfo":{"roomId":"123456","status":2,"monetizeType":0,"joinLimitTypes":[0],"roomTitle":"旅行","pullConfig":"{\"h264\":[{\"quality_type\":\"HD\",\"quality_type_name\":\"原画\",\"master_url\":\"https://live-source-play.xhscdn.com/live/123456.flv\"}]}"},"hostInfo":{"nickName":"小红薯"}}}};</script>"#;
        let (snap, tiers) = parse_share_page(html, "123456").unwrap();
        assert!(snap.is_live);
        assert_eq!(tiers[0].1[0].format, StreamFormat::Flv);
    }
}
