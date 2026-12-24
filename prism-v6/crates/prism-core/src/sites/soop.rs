//! SOOP (formerly AfreecaTV) adapter with Cookie injection, grade-19 private-mode tagging,
//! multi-preset HLS assignment + AID key resolution, and chat endpoint discovery.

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

pub const SOOP_LIVE_BASE: &str = "https://live.sooplive.com";
pub const SOOP_SEARCH_BASE: &str = "https://sch.sooplive.com";
pub const SOOP_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/137.0.0.0 Safari/537.36";

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn headers(cookie: &str) -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), SOOP_USER_AGENT.to_string());
    h.insert(
        "referer".to_string(),
        "https://www.sooplive.com/".to_string(),
    );
    h.insert(
        "origin".to_string(),
        "https://play.sooplive.com".to_string(),
    );
    if !cookie.trim().is_empty() {
        h.insert("cookie".to_string(), cookie.trim().to_string());
    }
    h
}

fn media_headers(room_id: &str, cookie: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), SOOP_USER_AGENT.to_string());
    h.insert(
        "origin".to_string(),
        "https://play.sooplive.com".to_string(),
    );
    h.insert(
        "referer".to_string(),
        format!("https://play.sooplive.com/{room_id}"),
    );
    if !cookie.trim().is_empty() {
        h.insert("cookie".to_string(), cookie.trim().to_string());
    }
    h
}

fn chip_to_chat_host(ip: &str) -> Option<String> {
    let mut hex = String::with_capacity(8);
    let mut count = 0usize;
    for part in ip.split('.') {
        let octet = part.parse::<u8>().ok()?;
        hex.push_str(&format!("{octet:02X}"));
        count += 1;
    }
    if count == 4 {
        Some(format!("chat-{hex}.sooplive.com"))
    } else {
        None
    }
}

fn parse_card(item: &Value, cover_key: &str) -> Option<RoomSnapshot> {
    let id = item.get("user_id").and_then(Value::as_str)?.trim();
    if id.is_empty() {
        return None;
    }
    let grade = item
        .get("broad_grade")
        .or_else(|| item.get("grade"))
        .and_then(json_i64)
        .unwrap_or(0);
    let is_adult = grade == 19;
    let nick = item
        .get("user_nick")
        .and_then(Value::as_str)
        .unwrap_or(id)
        .to_string();
    let title = item
        .get("broad_title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let area = item
        .get("broad_cate_name")
        .or_else(|| item.get("category_name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let cover_url = item
        .get(cover_key)
        .and_then(Value::as_str)
        .map(|s| {
            if s.starts_with("//") {
                format!("https:{s}")
            } else {
                s.to_string()
            }
        })
        .filter(|s| s.starts_with("http"));
    Some(RoomSnapshot {
        platform_id: "soop".to_string(),
        room_id: id.to_string(),
        title: title.clone(),
        creator_name: nick,
        cover_url,
        is_live: true,
        domain: DomainClassifier::classify(area, &[title]),
        aspect: AspectProfile::Landscape16x9,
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
        metadata: BTreeMap::new(),
    })
}

/// Async live adapter for SOOP (formerly AfreecaTV).
pub struct SoopAdapter {
    client: Arc<StealthTlsClient>,
    live_base: String,
    search_base: String,
}

impl SoopAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self::with_base_urls(client, SOOP_LIVE_BASE, SOOP_SEARCH_BASE)
    }

    pub fn with_base_urls(
        client: Arc<StealthTlsClient>,
        live_base: impl Into<String>,
        search_base: impl Into<String>,
    ) -> Self {
        Self {
            client,
            live_base: live_base.into().trim_end_matches('/').to_string(),
            search_base: search_base.into().trim_end_matches('/').to_string(),
        }
    }

    async fn player_live_api(
        &self,
        room_id: &str,
        req_type: &str,
        bno: &str,
        quality: &str,
        cookie: &str,
    ) -> PrismResult<Value> {
        let url = format!(
            "{}/afreeca/player_live_api.php?bjid={}",
            self.live_base,
            percent_encode_component(room_id)
        );
        let form = format!(
            "bid={}&bno={}&type={req_type}&pwd=&player_type=html5&stream_type=common&quality={quality}&mode=landing&from_api=0&is_revive=false",
            percent_encode_component(room_id),
            percent_encode_component(bno),
        );
        let mut h = headers(cookie);
        h.insert(
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        );
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &url,
                &h,
                Some(Bytes::from(form)),
                "soop",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "soop".to_string(),
            message: format!("player_live_api invalid json: {e}"),
        })?;
        root.get("CHANNEL")
            .cloned()
            .ok_or_else(|| PrismError::Parse {
                platform: "soop".to_string(),
                message: "player_live_api missing CHANNEL".to_string(),
            })
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let id = SoopSite.parse_room_id(room_id)?;
        let ch = self
            .player_live_api(&id, "live", "", "HD", cookie.unwrap_or(""))
            .await?;
        let result = ch.get("RESULT").and_then(json_i64).unwrap_or(0);
        let is_adult = result == -6 || ch.get("GRADE").and_then(json_i64) == Some(19);
        let is_live =
            (result == 1 && ch.get("VIEWPRESET").is_some()) || matches!(result, -6 | -8 | -14);
        let mut metadata = BTreeMap::new();
        match result {
            -6 => {
                metadata.insert("restriction".to_string(), "adult".to_string());
            }
            -8 => {
                metadata.insert("restriction".to_string(), "password".to_string());
            }
            -14 => {
                metadata.insert("restriction".to_string(), "subscribers_only".to_string());
            }
            _ => {}
        }
        Ok(RoomSnapshot {
            platform_id: "soop".to_string(),
            room_id: id.clone(),
            title: ch
                .get("TITLE")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            creator_name: ch
                .get("BJNICK")
                .and_then(Value::as_str)
                .unwrap_or(&id)
                .to_string(),
            cover_url: ch
                .get("BNO")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|b| format!("https://liveimg.sooplive.co.kr/m/{b}")),
            is_live,
            domain: DomainClassifier::classify("", &[]),
            aspect: AspectProfile::Landscape16x9,
            language: Some("ko".to_string()),
            content_rating: if is_adult {
                ContentRating::Nsfw
            } else {
                ContentRating::General
            },
            tags: vec![],
            metadata,
        })
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let id = SoopSite.parse_room_id(room_id)?;
        let ck = cookie.unwrap_or("");
        let ch = self.player_live_api(&id, "live", "", "HD", ck).await?;
        let result = ch.get("RESULT").and_then(json_i64).unwrap_or(0);
        if result == -6 {
            return Err(PrismError::Parse {
                platform: "soop".to_string(),
                message: "age-restricted broadcast requires SOOP Cookie".to_string(),
            });
        }
        if result != 1 {
            return Err(PrismError::Parse {
                platform: "soop".to_string(),
                message: format!("stream unavailable (RESULT={result})"),
            });
        }
        let bno = ch.get("BNO").and_then(Value::as_str).unwrap_or("");
        let rmd = ch
            .get("RMD")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim_end_matches('/');
        let cdn = ch.get("CDN").and_then(Value::as_str).unwrap_or("gcp_cdn");
        let presets = ch
            .get("VIEWPRESET")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut qualities = Vec::new();
        for p in presets {
            let Some(name) = p.get("name").and_then(Value::as_str) else {
                continue;
            };
            if name.eq_ignore_ascii_case("auto") {
                continue;
            }
            let bps = p.get("bps").and_then(json_i64).unwrap_or(0);
            let sort = match name.to_ascii_lowercase().as_str() {
                "original" | "origin" => 600_000_000,
                "master" => 500_000_000,
                "hd8k" | "fullhd" => 400_000_000,
                "hd4k" => 350_000_000,
                "hd" => 300_000_000,
                "sd" => 200_000_000,
                _ => i32::try_from(bps).unwrap_or(0),
            };
            qualities.push(PlayQuality {
                id: name.to_string(),
                label: name.to_string(),
                sort_order: sort,
                codec: None,
            });
        }
        qualities.sort_by_key(|a| std::cmp::Reverse(a.sort_order));
        let chosen = quality_id
            .filter(|q| qualities.iter().any(|x| x.id == *q))
            .or_else(|| qualities.first().map(|q| q.id.as_str()))
            .unwrap_or("original")
            .to_string();

        let assign_url = format!(
            "{rmd}/broad_stream_assign.html?return_type={cdn}&broad_key={bno}-common-{chosen}-hls"
        );
        let assign_resp = self
            .client
            .send_request_full(
                Method::GET,
                &assign_url,
                &headers(ck),
                None,
                "soop",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let assign_root: Value =
            serde_json::from_slice(&assign_resp.body).map_err(|e| PrismError::Parse {
                platform: "soop".to_string(),
                message: format!("broad_stream_assign invalid json: {e}"),
            })?;
        let view_url = assign_root
            .get("view_url")
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("http"))
            .ok_or_else(|| PrismError::Parse {
                platform: "soop".to_string(),
                message: "broad_stream_assign missing view_url".to_string(),
            })?;
        let aid_ch = self.player_live_api(&id, "aid", bno, &chosen, ck).await?;
        let aid = aid_ch
            .get("AID")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| PrismError::Parse {
                platform: "soop".to_string(),
                message: "missing stream AID".to_string(),
            })?;
        let sep = if view_url.contains('?') { '&' } else { '?' };
        let full_url = format!("{view_url}{sep}aid={aid}");
        Ok(PlayResolution {
            platform_id: "soop".to_string(),
            room_id: id.clone(),
            applied_quality_id: chosen,
            qualities,
            lines: vec![PlayLine {
                line_id: cdn.to_string(),
                url: full_url,
                format: StreamFormat::Hls,
                codec: None,
                headers: media_headers(&id, ck),
                expires_at_ms: None,
            }],
        })
    }

    pub async fn fetch_popular(&self, page: u32, include_nsfw: bool) -> PrismResult<LiveRoomPage> {
        let p = page.max(1);
        let url = format!(
            "{}/api/main_broad_list_api.php?selectType=action&selectValue=all&orderType=view_cnt&pageNo={p}&lang=ko_KR",
            self.live_base
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(""),
                None,
                "soop",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "soop".to_string(),
            message: format!("main_broad_list invalid json: {e}"),
        })?;
        let rows = root
            .get("broad")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = rows
            .iter()
            .filter_map(|item| parse_card(item, "broad_thumb"))
            .filter(|r| include_nsfw || r.content_rating != ContentRating::Nsfw)
            .collect();
        let has_more = !rows.is_empty();
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn search_rooms(
        &self,
        keyword: &str,
        page: u32,
        include_nsfw: bool,
    ) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            return Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            });
        }
        let url = format!(
            "{}/api.php?l=DF&m=liveSearch&c=UTF-8&w=webk&isMobile=0&onlyParent=1&szType=json&szOrder=score&szKeyword={}&nPageNo={}&nListCnt=20&tab=live&location=total_search&isHashSearch=0&v=2.0",
            self.search_base,
            percent_encode_component(trimmed),
            page.max(1)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(""),
                None,
                "soop",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "soop".to_string(),
            message: format!("liveSearch invalid json: {e}"),
        })?;
        let rows = root
            .get("REAL_BROAD")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = rows
            .iter()
            .filter_map(|item| parse_card(item, "broad_img"))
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
        let id = SoopSite.parse_room_id(room_id)?;
        let ck = cookie.unwrap_or("");
        let ch = self.player_live_api(&id, "live", "", "HD", ck).await?;
        let chat_no = ch
            .get("CHATNO")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| PrismError::Parse {
                platform: "soop".to_string(),
                message: "missing CHATNO".to_string(),
            })?;
        let host = ch
            .get("CHDOMAIN")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                ch.get("CHIP")
                    .and_then(Value::as_str)
                    .and_then(chip_to_chat_host)
            })
            .ok_or_else(|| PrismError::Parse {
                platform: "soop".to_string(),
                message: "missing CHDOMAIN/CHIP".to_string(),
            })?;
        let port = ch.get("CHPT").and_then(json_i64).unwrap_or(0);
        if port <= 0 || port >= 65535 {
            return Err(PrismError::Parse {
                platform: "soop".to_string(),
                message: "invalid CHPT".to_string(),
            });
        }
        let mut h = BTreeMap::new();
        h.insert(
            "origin".to_string(),
            "https://play.sooplive.com".to_string(),
        );
        h.insert("user-agent".to_string(), SOOP_USER_AGENT.to_string());
        h.insert("sec-websocket-protocol".to_string(), "chat".to_string());
        Ok(DanmakuEndpoint {
            platform_id: "soop".to_string(),
            room_id: id.clone(),
            urls: vec![
                format!("wss://{host}:{}/Websocket/{id}", port + 1),
                format!("ws://{host}:{port}/Websocket/{id}"),
            ],
            token: chat_no.to_string(),
            uid: 0,
            buvid: String::new(),
            headers: h,
        })
    }
}

pub struct SoopSite;

impl LiveSite for SoopSite {
    fn platform_id(&self) -> &'static str {
        "soop"
    }

    fn display_name(&self) -> &'static str {
        "SOOP"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        let is_soop = ["sooplive.com", "sooplive.co.kr", "afreecatv.com"]
            .iter()
            .any(|h| host == *h || host.ends_with(&format!(".{h}")));
        if !is_soop {
            return None;
        }
        let seg = parsed.path_segments()?.find(|s| !s.is_empty())?;
        if matches!(
            seg.to_ascii_lowercase().as_str(),
            "live" | "vod" | "main" | "my" | "all" | "player"
        ) {
            return None;
        }
        Some(seg.to_string())
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim();
        if !trimmed.is_empty()
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "soop".to_string(),
            message: format!("invalid soop streamer id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_soop_grade_19_and_chip_chat_host() {
        assert_eq!(
            chip_to_chat_host("110.10.76.78").as_deref(),
            Some("chat-6E0A4C4E.sooplive.com")
        );
        let row = serde_json::json!({
            "user_id": "bjtest",
            "user_nick": "BJTest",
            "broad_title": "Night",
            "broad_grade": 19,
            "broad_thumb": "//liveimg.sooplive.co.kr/m/1.jpg"
        });
        let snap = parse_card(&row, "broad_thumb").unwrap();
        assert_eq!(snap.content_rating, ContentRating::Nsfw);
        assert_eq!(
            snap.cover_url.as_deref(),
            Some("https://liveimg.sooplive.co.kr/m/1.jpg")
        );
    }
}
