//! Kugou Live / Fanxing (酷狗直播 / 繁星) adapter: `index/list`, JSONP search,
//! `getEnterRoomInfo`, and `video/pc/live/pull/mutiline/streamaddr` (FLV/HLS multi-line).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::Value;

use crate::crypto::percent_encode_component;
use crate::{DomainClassifier, LiveSite};

pub const KUGOU_ORIGIN: &str = "https://fanxing.kugou.com";
pub const KUGOU_API_BASE: &str = "https://fx1.service.kugou.com";
pub const KUGOU_ROOM_BASE: &str = "https://service2.fanxing.kugou.com";
pub const KUGOU_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

fn is_room_id(s: &str) -> bool {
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

fn headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), KUGOU_UA.to_string());
    h.insert("origin".to_string(), KUGOU_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{KUGOU_ORIGIN}/"));
    h
}

fn media_headers(room_id: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), KUGOU_UA.to_string());
    h.insert("origin".to_string(), KUGOU_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{KUGOU_ORIGIN}/{room_id}"));
    h
}

fn normalize_img(v: Option<&Value>) -> Option<String> {
    let raw = v.and_then(Value::as_str)?.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.starts_with("//") {
        Some(format!("https:{raw}"))
    } else if raw.starts_with('/') {
        Some(format!("https://p3.fx.kgimg.com{raw}"))
    } else if let Some(rest) = raw.strip_prefix("http://") {
        Some(format!("https://{rest}"))
    } else if raw.starts_with("https://") {
        Some(raw.to_string())
    } else {
        None
    }
}

fn parse_jsonp(body: &str) -> Option<Value> {
    let open = body.find('(')?;
    let close = body.rfind(')')?;
    if close <= open {
        return None;
    }
    serde_json::from_str(&body[open + 1..close]).ok()
}

fn parse_card(raw: &Value) -> Option<RoomSnapshot> {
    let item = if raw.get("uiType").and_then(Value::as_str) == Some("star") {
        raw.get("data")?
    } else {
        raw
    };
    let room_id = item
        .get("roomId")
        .or_else(|| item.get("roomid"))
        .and_then(json_str_or_num)?;
    if !is_room_id(&room_id) {
        return None;
    }
    let nick = item
        .get("nickName")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let title = item
        .get("label")
        .or_else(|| item.get("topicContent"))
        .or_else(|| item.get("performContent"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&nick)
        .trim()
        .to_string();
    let state = item
        .get("liveStatus")
        .or_else(|| item.get("status"))
        .or_else(|| item.get("liveType"))
        .and_then(json_i64)
        .unwrap_or(0);
    Some(RoomSnapshot {
        platform_id: "kugoulive".to_string(),
        room_id,
        title: title.clone(),
        creator_name: nick,
        cover_url: normalize_img(item.get("imgPath"))
            .or_else(|| normalize_img(item.get("imagePath")))
            .or_else(|| normalize_img(item.get("userLogo"))),
        is_live: state > 0,
        domain: DomainClassifier::classify("音乐", &[title]),
        aspect: AspectProfile::Auto,
        language: Some("zh-CN".to_string()),
        content_rating: ContentRating::General,
        tags: vec!["音乐".to_string()],
        metadata: BTreeMap::new(),
    })
}

pub fn parse_streamaddr_json(
    body: &str,
    room_id: &str,
) -> PrismResult<Vec<(PlayQuality, Vec<PlayLine>)>> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "kugoulive".to_string(),
        message: format!("streamaddr invalid json: {e}"),
    })?;
    if root.get("code").and_then(json_i64) == Some(20001) {
        return Err(PrismError::NeedsLogin(format!(
            "kugoulive room `{room_id}` requires login"
        )));
    }
    let data = root.get("data").unwrap_or(&Value::Null);
    if data.get("status").and_then(json_i64) != Some(1) {
        return Err(PrismError::StreamUnavailable(format!(
            "kugoulive room `{room_id}` is offline"
        )));
    }
    let m_hdrs = media_headers(room_id);
    let mut groups: BTreeMap<String, (PlayQuality, Vec<PlayLine>)> = BTreeMap::new();
    if let Some(lines) = data.get("lines").and_then(Value::as_array) {
        for line in lines {
            let sid = line
                .get("sid")
                .and_then(json_str_or_num)
                .unwrap_or_else(|| "line".to_string());
            if let Some(profiles) = line.get("streamProfiles").and_then(Value::as_array) {
                for p in profiles {
                    let rate = p.get("rate").and_then(json_i64).unwrap_or(0) as i32;
                    for (arr_key, fmt, fmt_tag) in [
                        ("httpsFlv", StreamFormat::Flv, "flv"),
                        ("httpsHls", StreamFormat::Hls, "hls"),
                    ] {
                        if let Some(urls) = p.get(arr_key).and_then(Value::as_array) {
                            for uval in urls {
                                let Some(u) = uval.as_str().filter(|s| s.starts_with("https://"))
                                else {
                                    continue;
                                };
                                let qid = format!("{fmt_tag}:{rate}");
                                let label = format!("{} · {}k", fmt_tag.to_ascii_uppercase(), rate);
                                let entry = groups.entry(qid.clone()).or_insert_with(|| {
                                    (
                                        PlayQuality {
                                            id: qid,
                                            label,
                                            sort_order: rate,
                                            codec: None,
                                        },
                                        Vec::new(),
                                    )
                                });
                                if entry.1.iter().all(|l| l.url != u) {
                                    entry.1.push(PlayLine {
                                        line_id: format!("{sid}:{fmt_tag}"),
                                        url: u.to_string(),
                                        format: fmt,
                                        codec: None,
                                        headers: m_hdrs.clone(),
                                        expires_at_ms: None,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let mut out: Vec<(PlayQuality, Vec<PlayLine>)> = groups.into_values().collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.0.sort_order));
    Ok(out)
}

pub struct KugouLiveAdapter {
    client: Arc<StealthTlsClient>,
    api_base: String,
    room_base: String,
}

impl KugouLiveAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            api_base: KUGOU_API_BASE.to_string(),
            room_base: KUGOU_ROOM_BASE.to_string(),
        }
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let id = KugouLiveSite.parse_room_id(room_id)?;
        let url = format!(
            "{}/roomcen/room/web/cdn/getEnterRoomInfo?roomId={id}",
            self.room_base
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "kugoulive",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "kugoulive".to_string(),
            message: format!("getEnterRoomInfo invalid json: {e}"),
        })?;
        let data = root.get("data").unwrap_or(&Value::Null);
        let info = data
            .get("normalRoomInfo")
            .filter(|v| v.is_object())
            .ok_or_else(|| PrismError::NotFound(format!("kugoulive room `{id}` not found")))?;
        let nick = info
            .get("nickName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let kugou_id = info.get("kugouId").and_then(json_i64).unwrap_or(0);
        if nick.is_empty() && kugou_id == 0 {
            return Err(PrismError::NotFound(format!(
                "kugoulive room `{id}` does not exist"
            )));
        }
        let is_live = data.get("liveType").and_then(json_i64) != Some(-1)
            && data
                .get("liveSessionId")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
        Ok(RoomSnapshot {
            platform_id: "kugoulive".to_string(),
            room_id: id,
            title: String::new(),
            creator_name: nick,
            cover_url: normalize_img(info.get("imgPath")),
            is_live,
            domain: DomainClassifier::classify("音乐", &[]),
            aspect: AspectProfile::Auto,
            language: Some("zh-CN".to_string()),
            content_rating: ContentRating::General,
            tags: vec!["音乐".to_string()],
            metadata: BTreeMap::new(),
        })
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let id = KugouLiveSite.parse_room_id(room_id)?;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let url = format!(
            "{}/video/pc/live/pull/mutiline/streamaddr?std_rid={id}&std_plat=7&std_kid=0&streamType=1-2-4-5-8&ua=fx-flash&targetLiveTypes=1-5-6&version=1000&supportEncryptMode=1&appid=1010&_={now_ms}",
            self.api_base
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "kugoulive",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "kugoulive".to_string(),
            message: format!("streamaddr invalid UTF-8: {e}"),
        })?;
        let tiers = parse_streamaddr_json(&text, &id)?;
        if tiers.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "kugoulive room `{id}` has no playable stream lines"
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
            platform_id: "kugoulive".to_string(),
            room_id: id,
            applied_quality_id: applied,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self, page: u32) -> PrismResult<LiveRoomPage> {
        let p = page.max(1);
        let url = format!(
            "{}/mfanxing-home/h5/cdn/room/index/list?pid=0&kugouId=0&doubleLiveFirst=1&sysVersion=0&platform=7&device=PureLive-Web&channel=0&version=99999&longitude=0&latitude=0&appid=1010&liveTypeFilter=0&isNew=0&entranceType=0&uiMode=0&page={p}",
            self.api_base
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "kugoulive",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "kugoulive".to_string(),
            message: format!("list invalid json: {e}"),
        })?;
        let data = root.get("data").unwrap_or(&Value::Null);
        let rows = data
            .get("list")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = rows.iter().filter_map(parse_card).collect();
        let has_more = data
            .get("hasNextPage")
            .map(|v| v.as_bool().unwrap_or(false) || json_i64(v) == Some(1))
            .unwrap_or(false);
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn search_rooms(&self, keyword: &str) -> PrismResult<LiveRoomPage> {
        let trimmed = keyword.trim();
        if trimmed.is_empty() {
            return Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            });
        }
        let url = format!(
            "{}/pt_search/pcsearch/v1/type_all.jsonp?keywords={}&nums=30,0,0,0&callback=prismCb",
            self.api_base,
            percent_encode_component(trimmed)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers(),
                None,
                "kugoulive",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8_lossy(&resp.body);
        let root = parse_jsonp(&text).ok_or_else(|| PrismError::Parse {
            platform: "kugoulive".to_string(),
            message: "search returned invalid JSONP".to_string(),
        })?;
        let rows = root
            .get("data")
            .and_then(|d| d.get("anchor"))
            .and_then(|a| a.get("list"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = rows.iter().filter_map(parse_card).collect();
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
        let id = KugouLiveSite.parse_room_id(room_id)?;
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), KUGOU_ORIGIN.to_string());
        h.insert("referer".to_string(), format!("{KUGOU_ORIGIN}/{id}"));
        h.insert("user-agent".to_string(), KUGOU_UA.to_string());
        Ok(DanmakuEndpoint {
            platform_id: "kugoulive".to_string(),
            room_id: id,
            urls: vec![format!(
                "{}/socket_scheduler/pc/binary/v2/address.jsonp",
                self.api_base
            )],
            token: String::new(),
            uid: 0,
            buvid: String::new(),
            headers: h,
        })
    }
}

pub struct KugouLiveSite;

impl LiveSite for KugouLiveSite {
    fn platform_id(&self) -> &'static str {
        "kugoulive"
    }

    fn display_name(&self) -> &'static str {
        "酷狗直播"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        if !parsed.host_str()?.eq_ignore_ascii_case("fanxing.kugou.com") {
            return None;
        }
        let seg = parsed.path_segments()?.find(|s| !s.is_empty())?;
        if is_room_id(seg) {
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
        if is_room_id(trimmed) {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "kugoulive".to_string(),
            message: format!("invalid kugoulive room id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kugou_jsonp_and_streamaddr() {
        let jp = parse_jsonp(r#"prismCb({"status":1,"data":{"anchor":{"list":[]}}});"#).unwrap();
        assert_eq!(jp["status"], 1);
        let sa = r#"{"data":{"status":1,"lines":[{"sid":1,"streamProfiles":[{"rate":2000,"httpsFlv":["https://fx.kugou.test/live.flv"]}]}]}}"#;
        let tiers = parse_streamaddr_json(sa, "12345").unwrap();
        assert_eq!(tiers[0].1[0].format, StreamFormat::Flv);
    }
}
