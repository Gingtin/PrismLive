//! AcFun Live (AcFun 直播) adapter: `channel/list`, `live/info`, anonymous visitor login,
//! `startPlay` adaptive manifest qualities, and `ajaxpipe` user search.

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
use serde_json::Value;

use crate::crypto::percent_encode_component;
use crate::{DomainClassifier, LiveSite};

pub const ACFUN_LIVE_BASE: &str = "https://live.acfun.cn";
pub const ACFUN_ID_BASE: &str = "https://id.app.acfun.cn";
pub const ACFUN_KSZT_BASE: &str = "https://api.kuaishouzt.com";
pub const ACFUN_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

fn is_author_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 20 && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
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
    h.insert("user-agent".to_string(), ACFUN_USER_AGENT.to_string());
    h.insert("referer".to_string(), format!("{ACFUN_LIVE_BASE}/"));
    h
}

fn media_headers() -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), ACFUN_USER_AGENT.to_string());
    h.insert("referer".to_string(), format!("{ACFUN_LIVE_BASE}/"));
    h.insert("origin".to_string(), ACFUN_LIVE_BASE.to_string());
    h
}

fn random_did() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(123456789);
    const ALPHA: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut state = nanos ^ 0x9E37_79B9_7F4A_7C15;
    let mut out = String::from("web_");
    for _ in 0..16 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let idx = ((state >> 33) as usize) % ALPHA.len();
        out.push(ALPHA[idx] as char);
    }
    out
}

fn parse_room(item: &Value) -> Option<RoomSnapshot> {
    let author_id = item.get("authorId").and_then(json_str_or_num)?;
    if !is_author_id(&author_id) {
        return None;
    }
    let user = item.get("user")?;
    let nick = user.get("name").and_then(Value::as_str)?.trim().to_string();
    let live_id = item
        .get("liveId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let is_live = !live_id.is_empty();
    let title = item
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let area = item
        .get("type")
        .and_then(|t| t.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let cover_url = item
        .get("coverUrls")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("http"))
        .map(ToString::to_string);
    let mut metadata = BTreeMap::new();
    if is_live {
        metadata.insert("live_id".to_string(), live_id.to_string());
    }
    if item
        .get("paidShowUuid")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
        && item.get("paidShowUserBuyStatus").and_then(Value::as_bool) != Some(true)
    {
        metadata.insert("restriction".to_string(), "paid".to_string());
    }
    Some(RoomSnapshot {
        platform_id: "acfun".to_string(),
        room_id: author_id,
        title: title.clone(),
        creator_name: nick,
        cover_url,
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

type AcfunStartPlay = (
    String,
    String,
    Vec<(PlayQuality, Vec<PlayLine>)>,
    Vec<String>,
);

pub fn parse_start_play_json(body: &str, author_id: &str) -> PrismResult<AcfunStartPlay> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "acfun".to_string(),
        message: format!("startPlay invalid json: {e}"),
    })?;
    let result = root.get("result").and_then(json_i64).unwrap_or(-1);
    if result == 129004 {
        return Err(PrismError::StreamUnavailable(format!(
            "acfun room `{author_id}` is offline"
        )));
    }
    if result == 380205 {
        return Err(PrismError::SecurityPolicy(format!(
            "acfun room `{author_id}` requires paid ticket"
        )));
    }
    if result != 1 {
        return Err(PrismError::Parse {
            platform: "acfun".to_string(),
            message: format!("startPlay refused: result={result}"),
        });
    }
    let data = root.get("data").ok_or_else(|| PrismError::Parse {
        platform: "acfun".to_string(),
        message: "startPlay missing data".to_string(),
    })?;
    let live_id = data
        .get("liveId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PrismError::Parse {
            platform: "acfun".to_string(),
            message: "startPlay missing liveId".to_string(),
        })?
        .to_string();
    let vpr_val: Value = match data.get("videoPlayRes") {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
        Some(v) => v.clone(),
        None => Value::Null,
    };
    let manifests = vpr_val
        .get("liveAdaptiveManifest")
        .and_then(Value::as_array)
        .ok_or_else(|| PrismError::Parse {
            platform: "acfun".to_string(),
            message: "startPlay missing liveAdaptiveManifest".to_string(),
        })?;
    let m_hdrs = media_headers();
    let mut map: BTreeMap<String, (PlayQuality, Vec<PlayLine>)> = BTreeMap::new();
    for mf in manifests {
        let Some(reps) = mf
            .get("adaptationSet")
            .and_then(|s| s.get("representation"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for rep in reps {
            if rep.get("hidden").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let Some(url) = rep
                .get("url")
                .and_then(Value::as_str)
                .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            else {
                continue;
            };
            let qtype = rep
                .get("qualityType")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let id = if !qtype.is_empty() {
                qtype.to_string()
            } else if let Some(n) = rep.get("id").and_then(json_i64) {
                format!("id:{n}")
            } else {
                continue;
            };
            let label = rep
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(match qtype {
                    "STANDARD" => "高清",
                    "HIGH" => "超清",
                    "SUPER" => "蓝光",
                    "BLUE_RAY" => "高码率",
                    _ => "清晰度",
                })
                .to_string();
            let rank = if let Some(lv) = rep.get("level").and_then(json_i64).filter(|l| *l >= 0) {
                1_000_000 + (lv.min(999_999) as i32)
            } else {
                rep.get("bitrate")
                    .and_then(json_i64)
                    .unwrap_or(0)
                    .clamp(0, 999_999) as i32
            };
            let fmt = if url.to_ascii_lowercase().contains(".m3u8") {
                StreamFormat::Hls
            } else {
                StreamFormat::Flv
            };
            let line_id = url::Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(ToString::to_string))
                .unwrap_or_else(|| "acfun".to_string());
            let entry = map.entry(id.clone()).or_insert_with(|| {
                (
                    PlayQuality {
                        id,
                        label,
                        sort_order: rank,
                        codec: None,
                    },
                    Vec::new(),
                )
            });
            if rank > entry.0.sort_order {
                entry.0.sort_order = rank;
            }
            if entry.1.iter().all(|l| l.url != url) {
                entry.1.push(PlayLine {
                    line_id,
                    url: url.to_string(),
                    format: fmt,
                    codec: None,
                    headers: m_hdrs.clone(),
                    expires_at_ms: None,
                });
            }
        }
    }
    let mut tiers: Vec<(PlayQuality, Vec<PlayLine>)> = map.into_values().collect();
    tiers.sort_by_key(|a| std::cmp::Reverse(a.0.sort_order));
    let tickets = data
        .get("availableTickets")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let enter_room_attach = data
        .get("enterRoomAttach")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Ok((live_id, enter_room_attach, tiers, tickets))
}

pub struct AcfunAdapter {
    client: Arc<StealthTlsClient>,
    live_base: String,
    id_base: String,
    kszt_base: String,
}

impl AcfunAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            live_base: ACFUN_LIVE_BASE.to_string(),
            id_base: ACFUN_ID_BASE.to_string(),
            kszt_base: ACFUN_KSZT_BASE.to_string(),
        }
    }

    async fn visitor_login(&self) -> PrismResult<(String, String, String, String)> {
        let did = random_did();
        let url = format!("{}/rest/app/visitor/login", self.id_base);
        let mut h = api_headers();
        h.insert(
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        );
        h.insert("cookie".to_string(), format!("_did={did};"));
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &url,
                &h,
                Some(Bytes::from_static(b"sid=acfun.api.visitor")),
                "acfun",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "acfun".to_string(),
            message: format!("visitor/login invalid json: {e}"),
        })?;
        if root.get("result").and_then(json_i64) != Some(0) {
            return Err(PrismError::Parse {
                platform: "acfun".to_string(),
                message: "visitor/login refused".to_string(),
            });
        }
        let user_id = root
            .get("userId")
            .and_then(json_str_or_num)
            .ok_or_else(|| PrismError::Parse {
                platform: "acfun".to_string(),
                message: "visitor/login missing userId".to_string(),
            })?;
        let token = root
            .get("acfun.api.visitor_st")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| PrismError::Parse {
                platform: "acfun".to_string(),
                message: "visitor/login missing visitor_st".to_string(),
            })?
            .to_string();
        let security = root
            .get("acSecurity")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Ok((user_id, did, token, security))
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let id = AcfunSite.parse_room_id(room_id)?;
        let url = format!("{}/api/live/info?authorId={id}", self.live_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &api_headers(),
                None,
                "acfun",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "acfun".to_string(),
            message: format!("live/info invalid json: {e}"),
        })?;
        let user = root.get("user").filter(|v| v.is_object());
        if user
            .and_then(|u| u.get("id"))
            .and_then(json_str_or_num)
            .is_none_or(|uid| uid == "0")
        {
            return Err(PrismError::NotFound(format!(
                "acfun author `{id}` not found"
            )));
        }
        parse_room(&root).ok_or_else(|| PrismError::Parse {
            platform: "acfun".to_string(),
            message: format!("invalid acfun room payload for `{id}`"),
        })
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let author_id = AcfunSite.parse_room_id(room_id)?;
        let (uid, did, token, _) = self.visitor_login().await?;
        let url = format!(
            "{}/rest/zt/live/web/startPlay?subBiz=mainApp&kpn=ACFUN_APP&kpf=PC_WEB&userId={uid}&did={did}&acfun.api.visitor_st={}",
            self.kszt_base,
            percent_encode_component(&token)
        );
        let mut h = api_headers();
        h.insert(
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        );
        let body = format!("authorId={author_id}&pullStreamType=FLV");
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &url,
                &h,
                Some(Bytes::from(body)),
                "acfun",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "acfun".to_string(),
            message: format!("startPlay invalid UTF-8: {e}"),
        })?;
        let (_, _, tiers, _) = parse_start_play_json(&text, &author_id)?;
        if tiers.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "acfun room `{author_id}` returned no playable representations"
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
            platform_id: "acfun".to_string(),
            room_id: author_id,
            applied_quality_id: applied,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self, page: u32, page_size: u32) -> PrismResult<LiveRoomPage> {
        let pcursor = if page <= 1 {
            String::new()
        } else {
            (page - 1).to_string()
        };
        let url = format!(
            "{}/api/channel/list?count={}&pcursor={}",
            self.live_base,
            page_size.clamp(1, 60),
            pcursor
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &api_headers(),
                None,
                "acfun",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "acfun".to_string(),
            message: format!("channel/list invalid json: {e}"),
        })?;
        let data = root.get("channelListData").unwrap_or(&root);
        let list = data
            .get("liveList")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = list.iter().filter_map(parse_room).collect();
        let cursor = data
            .get("pcursor")
            .and_then(json_str_or_num)
            .unwrap_or_default();
        let has_more = !cursor.is_empty() && cursor != "no_more";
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
        let url = format!(
            "https://www.acfun.cn/search?keyword={}&type=user&pCursor={}&quickViewId=up-list&reqID=1&ajaxpipe=1",
            percent_encode_component(trimmed),
            page.max(1)
        );
        let mut h = HashMap::new();
        h.insert("user-agent".to_string(), ACFUN_USER_AGENT.to_string());
        h.insert(
            "referer".to_string(),
            "https://www.acfun.cn/search".to_string(),
        );
        let resp = self
            .client
            .send_request_full(Method::GET, &url, &h, None, "acfun", NetworkMode::Direct)
            .await?;
        let raw = String::from_utf8_lossy(&resp.body);
        let json_part = raw
            .split("/*<!-- fetch-stream -->*/")
            .next()
            .unwrap_or(&raw);
        let root: Value = serde_json::from_str(json_part).map_err(|e| PrismError::Parse {
            platform: "acfun".to_string(),
            message: format!("search invalid json: {e}"),
        })?;
        let html = root.get("html").and_then(Value::as_str).unwrap_or("");
        let mut rooms = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for chunk in html.split("data-up-exposure-log=\"").skip(1) {
            let Some(end_q) = chunk.find('"') else {
                continue;
            };
            let decoded = chunk[..end_q].replace("&quot;", "\"");
            let Ok(meta) = serde_json::from_str::<Value>(&decoded) else {
                continue;
            };
            let Some(uid) = meta.get("up_id").and_then(json_str_or_num) else {
                continue;
            };
            if !is_author_id(&uid) || !seen.insert(uid.clone()) {
                continue;
            }
            let is_live = meta
                .get("is_on_live")
                .map(|v| {
                    v.as_bool()
                        .unwrap_or_else(|| v.as_str().is_some_and(|s| !s.trim().is_empty()))
                })
                .unwrap_or(false);
            let name = chunk
                .split("up__main__name")
                .nth(1)
                .and_then(|s| s.split('>').nth(1))
                .and_then(|s| s.split('<').next())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&uid)
                .to_string();
            rooms.push(RoomSnapshot {
                platform_id: "acfun".to_string(),
                room_id: uid,
                title: name.clone(),
                creator_name: name,
                cover_url: None,
                is_live,
                domain: DomainClassifier::classify("", &[]),
                aspect: AspectProfile::Landscape16x9,
                language: Some("zh-CN".to_string()),
                content_rating: ContentRating::General,
                tags: vec![],
                metadata: BTreeMap::new(),
            });
        }
        let has_more = rooms.len() >= 30;
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let author_id = AcfunSite.parse_room_id(room_id)?;
        let (uid, did, token, security) = self.visitor_login().await?;
        let url = format!(
            "{}/rest/zt/live/web/startPlay?subBiz=mainApp&kpn=ACFUN_APP&kpf=PC_WEB&userId={uid}&did={did}&acfun.api.visitor_st={}",
            self.kszt_base,
            percent_encode_component(&token)
        );
        let mut h = api_headers();
        h.insert(
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        );
        let body = format!("authorId={author_id}&pullStreamType=FLV");
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &url,
                &h,
                Some(Bytes::from(body)),
                "acfun",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "acfun".to_string(),
            message: format!("startPlay invalid UTF-8: {e}"),
        })?;
        let (live_id, enter_room_attach, _, tickets) = parse_start_play_json(&text, &author_id)?;
        let mut hdrs = BTreeMap::new();
        hdrs.insert("user-agent".to_string(), ACFUN_USER_AGENT.to_string());
        hdrs.insert("origin".to_string(), ACFUN_LIVE_BASE.to_string());
        hdrs.insert("x-prism-acfun-security".to_string(), security);
        hdrs.insert("x-prism-acfun-attach".to_string(), enter_room_attach);
        hdrs.insert("x-prism-acfun-tickets".to_string(), tickets.join(","));
        Ok(DanmakuEndpoint {
            platform_id: "acfun".to_string(),
            room_id: live_id,
            urls: vec!["wss://link.xiatou.com/".to_string()],
            token,
            uid: uid.parse::<u64>().unwrap_or(0),
            buvid: did,
            headers: hdrs,
        })
    }
}

pub struct AcfunSite;

impl LiveSite for AcfunSite {
    fn platform_id(&self) -> &'static str {
        "acfun"
    }

    fn display_name(&self) -> &'static str {
        "AcFun 直播"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        let candidate = match (host.as_str(), segs.as_slice()) {
            ("live.acfun.cn", ["live", id, ..]) => *id,
            ("m.acfun.cn", ["live", "detail", id, ..]) => *id,
            ("www.acfun.cn" | "acfun.cn", ["u", id, ..]) => id.strip_suffix(".aspx").unwrap_or(id),
            ("m.acfun.cn", ["upPage", id, ..]) => *id,
            _ => return None,
        };
        if is_author_id(candidate) {
            Some(candidate.to_string())
        } else {
            None
        }
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim();
        if is_author_id(trimmed) {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "acfun".to_string(),
            message: format!("invalid acfun author id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_acfun_start_play_manifest() {
        let json = r#"{
            "result": 1,
            "data": {
                "liveId": "live_99",
                "availableTickets": ["t1"],
                "videoPlayRes": "{\"liveAdaptiveManifest\":[{\"adaptationSet\":{\"representation\":[{\"qualityType\":\"SUPER\",\"name\":\"蓝光\",\"level\":100,\"url\":\"https://pull.acfun.test/live.flv\"}]}}]}"
            }
        }"#;
        let (lid, _, tiers, tickets) = parse_start_play_json(json, "12345").unwrap();
        assert_eq!(lid, "live_99");
        assert_eq!(tickets, vec!["t1"]);
        assert_eq!(tiers[0].0.label, "蓝光");
        assert_eq!(tiers[0].1[0].url, "https://pull.acfun.test/live.flv");
    }
}
