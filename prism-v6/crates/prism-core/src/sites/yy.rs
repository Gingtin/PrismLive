//! YY Live (YY 直播) adapter: `more/page.action`, `doSearch.json`, `liveInfoDetail`,
//! mobile HLS + `stream-manager.yy.com` FLV fallback, and H5 WebSocket danmaku endpoint.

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

use crate::crypto::percent_encode_component;
use crate::{DomainClassifier, LiveSite};

pub const YY_ORIGIN: &str = "https://www.yy.com";
pub const YY_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
const YY_MOBILE_UA: &str =
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 Version/17.0 Mobile/15E148 Safari/604.1";

fn is_channel_id(s: &str) -> bool {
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

fn https_img(v: Option<&Value>) -> Option<String> {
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

fn area_of_biz(biz: &str) -> &'static str {
    match biz {
        "sing" => "音乐",
        "talk" => "脱口秀",
        "dance" => "舞蹈",
        "red" => "户外",
        "pretty" => "颜值",
        "mc" => "喊麦",
        "sport" => "体育",
        "car" => "二次元",
        "game" => "王者荣耀",
        "zonghe" => "综合",
        _ => "",
    }
}

fn api_headers(cookie: &str) -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), YY_USER_AGENT.to_string());
    h.insert("accept".to_string(), "*/*".to_string());
    h.insert("origin".to_string(), YY_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{YY_ORIGIN}/"));
    if !cookie.trim().is_empty() {
        h.insert("cookie".to_string(), cookie.trim().to_string());
    }
    h
}

fn media_headers(cookie: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), YY_USER_AGENT.to_string());
    h.insert("origin".to_string(), YY_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{YY_ORIGIN}/"));
    if !cookie.trim().is_empty() {
        h.insert("cookie".to_string(), cookie.trim().to_string());
    }
    h
}

fn clean_title(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_suffix("正在直播")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| trimmed.to_string())
}

fn parse_card(item: &Value) -> Option<RoomSnapshot> {
    let sid = item.get("sid").and_then(json_str_or_num)?;
    if !is_channel_id(&sid) {
        return None;
    }
    let ssid = item
        .get("ssid")
        .and_then(json_str_or_num)
        .unwrap_or_else(|| sid.clone());
    let biz = item.get("biz").and_then(Value::as_str).unwrap_or("");
    let area = area_of_biz(biz);
    let title = clean_title(item.get("desc").and_then(Value::as_str).unwrap_or(""));
    let nick = item
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&sid)
        .to_string();
    let mut metadata = BTreeMap::new();
    metadata.insert("sid".to_string(), sid.clone());
    metadata.insert("ssid".to_string(), ssid);
    Some(RoomSnapshot {
        platform_id: "yy".to_string(),
        room_id: sid,
        title: title.clone(),
        creator_name: nick,
        cover_url: https_img(item.get("thumb2")).or_else(|| https_img(item.get("thumb"))),
        is_live: true,
        domain: DomainClassifier::classify(area, &[title]),
        aspect: AspectProfile::Auto,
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

fn parse_jsonp_object(body: &str) -> Option<Value> {
    let start = body.find('{')?;
    let end = body.rfind('}')?;
    if end < start {
        return None;
    }
    serde_json::from_str(&body[start..=end]).ok()
}

pub fn parse_page_info_sid_ssid(html: &str) -> Option<(String, String, String, String)> {
    let marker = html.find("pageInfo")?;
    let slice = &html[marker..html.len().min(marker + 4096)];
    let find_str = |key: &str| -> Option<String> {
        let idx = slice.find(key)?;
        let rest = &slice[idx + key.len()..];
        let colon = rest.find(':')?;
        let val = rest[colon + 1..].trim_start();
        let q = val.find('"')?;
        let inner = &val[q + 1..];
        let end_q = inner.find('"')?;
        Some(inner[..end_q].to_string())
    };
    let sid = find_str("sid").filter(|s| is_channel_id(s))?;
    let ssid = find_str("ssid")
        .filter(|s| is_channel_id(s))
        .unwrap_or_else(|| sid.clone());
    let nick = find_str("nick").unwrap_or_default();
    let room_name = find_str("roomName").unwrap_or_default();
    Some((sid, ssid, nick, room_name))
}

pub struct YyAdapter {
    client: Arc<StealthTlsClient>,
    web_base: String,
    stream_base: String,
    hls_base: String,
}

impl YyAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self {
            client,
            web_base: YY_ORIGIN.to_string(),
            stream_base: "https://stream-manager.yy.com".to_string(),
            hls_base: "https://interface.yy.com".to_string(),
        }
    }

    async fn live_info_detail(
        &self,
        sid: &str,
        requested_id: &str,
        cookie: &str,
    ) -> PrismResult<Option<(RoomSnapshot, String, String)>> {
        let url = format!("{}/api/liveInfoDetail/{sid}/{sid}/0", self.web_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &api_headers(cookie),
                None,
                "yy",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "yy".to_string(),
            message: format!("liveInfoDetail invalid json: {e}"),
        })?;
        let Some(data) = root.get("data").filter(|v| v.is_object()) else {
            return Ok(None);
        };
        let real_sid = data
            .get("sid")
            .and_then(json_str_or_num)
            .unwrap_or_else(|| sid.to_string());
        let ssid = data
            .get("ssid")
            .and_then(json_str_or_num)
            .unwrap_or_else(|| real_sid.clone());
        let mut snap = parse_card(data).unwrap_or(RoomSnapshot {
            platform_id: "yy".to_string(),
            room_id: requested_id.to_string(),
            title: clean_title(data.get("desc").and_then(Value::as_str).unwrap_or("")),
            creator_name: data
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(requested_id)
                .to_string(),
            cover_url: https_img(data.get("thumb2")).or_else(|| https_img(data.get("thumb"))),
            is_live: true,
            domain: DomainClassifier::classify("", &[]),
            aspect: AspectProfile::Auto,
            language: Some("zh-CN".to_string()),
            content_rating: ContentRating::General,
            tags: vec![],
            metadata: BTreeMap::new(),
        });
        snap.room_id = requested_id.to_string();
        snap.metadata.insert("sid".to_string(), real_sid.clone());
        snap.metadata.insert("ssid".to_string(), ssid.clone());
        Ok(Some((snap, real_sid, ssid)))
    }

    async fn resolve_channel(
        &self,
        room_id: &str,
        cookie: &str,
    ) -> PrismResult<(RoomSnapshot, String, String)> {
        let id = YySite.parse_room_id(room_id)?;
        if let Some(res) = self.live_info_detail(&id, &id, cookie).await? {
            return Ok(res);
        }
        let page_url = format!("{}/{id}", self.web_base);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &page_url,
                &api_headers(cookie),
                None,
                "yy",
                NetworkMode::Direct,
            )
            .await?;
        let html = String::from_utf8_lossy(&resp.body);
        if resp.status == 404 || html.contains("yycom_404") {
            return Err(PrismError::NotFound(format!("yy room `{id}` not found")));
        }
        let (sid, ssid, nick, room_name) = parse_page_info_sid_ssid(&html)
            .unwrap_or_else(|| (id.clone(), id.clone(), id.clone(), String::new()));
        if sid != id {
            if let Some(res) = self.live_info_detail(&sid, &id, cookie).await? {
                return Ok(res);
            }
        }
        let mut metadata = BTreeMap::new();
        metadata.insert("sid".to_string(), sid.clone());
        metadata.insert("ssid".to_string(), ssid.clone());
        Ok((
            RoomSnapshot {
                platform_id: "yy".to_string(),
                room_id: id,
                title: room_name,
                creator_name: nick,
                cover_url: None,
                is_live: false,
                domain: DomainClassifier::classify("", &[]),
                aspect: AspectProfile::Auto,
                language: Some("zh-CN".to_string()),
                content_rating: ContentRating::General,
                tags: vec![],
                metadata,
            },
            sid,
            ssid,
        ))
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        Ok(self.resolve_channel(room_id, cookie.unwrap_or("")).await?.0)
    }

    async fn fetch_mobile_hls(
        &self,
        sid: &str,
        ssid: &str,
        rate: &str,
        cookie: &str,
    ) -> Option<(String, i64)> {
        let url = format!(
            "{}/hls/new/get/{sid}/{ssid}/{rate}?source=wapyy&callback=",
            self.hls_base
        );
        let mut h = api_headers(cookie);
        h.insert("user-agent".to_string(), YY_MOBILE_UA.to_string());
        h.insert(
            "referer".to_string(),
            format!("https://wap.yy.com/mobileweb/{sid}/{ssid}"),
        );
        let resp = self
            .client
            .send_request_full(Method::GET, &url, &h, None, "yy", NetworkMode::Direct)
            .await
            .ok()?;
        let text = String::from_utf8(resp.body.to_vec()).ok()?;
        let obj = parse_jsonp_object(&text)?;
        if obj.get("code").and_then(json_i64) != Some(0) {
            return None;
        }
        let hls = obj
            .get("hls")
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("http"))?
            .to_string();
        let w = obj.get("width").and_then(json_i64).unwrap_or(0);
        let ht = obj.get("height").and_then(json_i64).unwrap_or(0);
        let short = if w > 0 && ht > 0 { w.min(ht) } else { 0 };
        Some((hls, short))
    }

    async fn fetch_stream_manager_flv(
        &self,
        sid: &str,
        ssid: &str,
        cookie: &str,
    ) -> Option<Vec<PlayLine>> {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis() as i64;
        let url = format!(
            "{}/v3/channel/streams?uid=0&cid={sid}&sid={ssid}&appid=0&sequence={now_ms}&encode=json",
            self.stream_base
        );
        let body = json!({
            "head": {
                "seq": now_ms,
                "appidstr": "0",
                "bidstr": "121",
                "cidstr": sid,
                "sidstr": ssid,
                "uid64": 0,
                "client_type": 108,
                "client_ver": "5.23.0-beta.2",
                "stream_sys_ver": 1,
                "app": "yylive_web",
                "playersdk_ver": "5.23.0-beta.2",
                "thundersdk_ver": "0",
                "streamsdk_ver": "5.23.0-beta.2"
            },
            "client_attribute": {
                "client": "web",
                "model": "web0",
                "cpu": "",
                "graphics_card": "",
                "os": "chrome",
                "osversion": "128.0.0.0",
                "vsdk_version": "",
                "app_identify": "",
                "app_version": "",
                "business": "",
                "width": "1366",
                "height": "768",
                "scale": "",
                "client_type": 8,
                "h265": 0
            },
            "avp_parameter": {
                "version": 1,
                "client_type": 8,
                "service_type": 0,
                "imsi": 0,
                "send_time": now_ms / 1000,
                "line_seq": -1,
                "gear": 1,
                "ssl": 1,
                "stream_format": 0
            }
        });
        let mut h = api_headers(cookie);
        h.insert(
            "content-type".to_string(),
            "text/plain;charset=UTF-8".to_string(),
        );
        h.insert("referer".to_string(), format!("{YY_ORIGIN}/{sid}/{ssid}"));
        let resp = self
            .client
            .send_request_full(
                Method::POST,
                &url,
                &h,
                Some(Bytes::from(body.to_string())),
                "yy",
                NetworkMode::Direct,
            )
            .await
            .ok()?;
        let root: Value = serde_json::from_slice(&resp.body).ok()?;
        let addrs = root
            .get("avp_info_res")
            .and_then(|a| a.get("stream_line_addr"))
            .and_then(Value::as_object)?;
        let m_hdrs = media_headers(cookie);
        let mut lines = Vec::new();
        for val in addrs.values() {
            let Some(raw_url) = val
                .get("cdn_info")
                .and_then(|c| c.get("url"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let full = if raw_url.starts_with("//") {
                format!("https:{raw_url}")
            } else {
                raw_url.to_string()
            };
            if !full.starts_with("http") {
                continue;
            }
            let fmt = if full.to_ascii_lowercase().contains(".m3u8") {
                StreamFormat::Hls
            } else {
                StreamFormat::Flv
            };
            let line_id = val
                .get("line_seq")
                .and_then(json_str_or_num)
                .unwrap_or_else(|| "yy".to_string());
            lines.push(PlayLine {
                line_id,
                url: full,
                format: fmt,
                codec: None,
                headers: m_hdrs.clone(),
                expires_at_ms: None,
            });
        }
        if lines.is_empty() {
            None
        } else {
            Some(lines)
        }
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let ck = cookie.unwrap_or("");
        let (snap, sid, ssid) = self.resolve_channel(room_id, ck).await?;
        let mut qualities = Vec::new();
        let mut line_map: HashMap<String, Vec<PlayLine>> = HashMap::new();
        let m_hdrs = media_headers(ck);

        for (rate, tier_name, sort) in [("4000", "高清", 4000), ("1200", "流畅", 1200)] {
            if let Some((hls, short)) = self.fetch_mobile_hls(&sid, &ssid, rate, ck).await {
                let qid = format!("mobile-hls:{rate}");
                let label = if short > 0 {
                    format!("{tier_name} · {short}p")
                } else {
                    tier_name.to_string()
                };
                qualities.push(PlayQuality {
                    id: qid.clone(),
                    label,
                    sort_order: sort,
                    codec: None,
                });
                line_map.insert(
                    qid,
                    vec![PlayLine {
                        line_id: "mobile-hls".to_string(),
                        url: hls,
                        format: StreamFormat::Hls,
                        codec: None,
                        headers: m_hdrs.clone(),
                        expires_at_ms: None,
                    }],
                );
            }
        }

        if qualities.is_empty() {
            if let Some(flv_lines) = self.fetch_stream_manager_flv(&sid, &ssid, ck).await {
                qualities.push(PlayQuality {
                    id: "flv:default".to_string(),
                    label: "原画".to_string(),
                    sort_order: 5000,
                    codec: None,
                });
                line_map.insert("flv:default".to_string(), flv_lines);
            }
        }

        if qualities.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "yy room `{}` has no available HLS or FLV stream",
                snap.room_id
            )));
        }

        let applied = quality_id
            .filter(|q| line_map.contains_key(*q))
            .map(ToString::to_string)
            .unwrap_or_else(|| qualities[0].id.clone());
        let lines = line_map.remove(&applied).unwrap_or_default();

        Ok(PlayResolution {
            platform_id: "yy".to_string(),
            room_id: snap.room_id,
            applied_quality_id: applied,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self, page: u32, page_size: u32) -> PrismResult<LiveRoomPage> {
        let p = page.max(1);
        let size = page_size.clamp(1, 60);
        let url = format!(
            "{}/more/page.action?page={p}&pageSize={size}&biz=other&subBiz=idx&moduleId=-1",
            self.web_base
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &api_headers(""),
                None,
                "yy",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "yy".to_string(),
            message: format!("more/page.action invalid json: {e}"),
        })?;
        let rows = root
            .get("data")
            .and_then(|d| d.get("data"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let rooms: Vec<RoomSnapshot> = rows.iter().filter_map(parse_card).collect();
        let has_more = rooms.len() >= usize::try_from(size).unwrap_or(20);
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
            "{}/apiSearch/doSearch.json?q={}&t=120&n={}",
            self.web_base,
            percent_encode_component(trimmed),
            page.max(1)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &api_headers(""),
                None,
                "yy",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "yy".to_string(),
            message: format!("doSearch invalid json: {e}"),
        })?;
        let docs = root
            .get("data")
            .and_then(|d| d.get("searchResult"))
            .and_then(|s| s.get("response"))
            .and_then(|r| r.get("120"))
            .and_then(|t| t.get("docs"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut rooms = Vec::new();
        for item in docs {
            let Some(sid) = item.get("sid").and_then(json_str_or_num) else {
                continue;
            };
            if !is_channel_id(&sid) {
                continue;
            }
            let title = clean_title(
                item.get("channelName")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            );
            let nick = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(&sid)
                .to_string();
            let area = item.get("category").and_then(Value::as_str).unwrap_or("");
            let is_live = item
                .get("liveOn")
                .and_then(|v| v.as_bool().or_else(|| json_i64(v).map(|n| n == 1)))
                .unwrap_or(false);
            rooms.push(RoomSnapshot {
                platform_id: "yy".to_string(),
                room_id: sid,
                title: title.clone(),
                creator_name: nick,
                cover_url: https_img(item.get("posterurl"))
                    .or_else(|| https_img(item.get("headurl"))),
                is_live,
                domain: DomainClassifier::classify(area, &[title]),
                aspect: AspectProfile::Auto,
                language: Some("zh-CN".to_string()),
                content_rating: ContentRating::General,
                tags: if area.is_empty() {
                    vec![]
                } else {
                    vec![area.to_string()]
                },
                metadata: BTreeMap::new(),
            });
        }
        let has_more = !rooms.is_empty();
        Ok(LiveRoomPage { rooms, has_more })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let (_, sid, ssid) = self.resolve_channel(room_id, cookie.unwrap_or("")).await?;
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), YY_ORIGIN.to_string());
        h.insert("user-agent".to_string(), YY_USER_AGENT.to_string());
        h.insert("x-prism-yy-topsid".to_string(), sid.clone());
        h.insert("x-prism-yy-subsid".to_string(), ssid.clone());
        Ok(DanmakuEndpoint {
            platform_id: "yy".to_string(),
            room_id: sid.clone(),
            urls: vec![
                "wss://h5-sinchl.yy.com/websocket?appid=yymwebh5&version=3.2.10".to_string(),
            ],
            token: ssid,
            uid: sid.parse::<u64>().unwrap_or(0),
            buvid: String::new(),
            headers: h,
        })
    }
}

pub struct YySite;

impl LiveSite for YySite {
    fn platform_id(&self) -> &'static str {
        "yy"
    }

    fn display_name(&self) -> &'static str {
        "YY 直播"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "yy.com" && !host.ends_with(".yy.com") {
            return None;
        }
        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        let candidate = match segs.as_slice() {
            ["mobileweb", id, ..] => *id,
            [id, ..] => *id,
            _ => return None,
        };
        if is_channel_id(candidate) {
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
        if is_channel_id(trimmed) {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "yy".to_string(),
            message: format!("invalid yy channel id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_yy_page_info_and_jsonp() {
        let html = r#"var pageInfo = { sid: "54880976", ssid: "54880976", nick: "阿哲", roomName: "唱歌" };"#;
        let (sid, ssid, nick, name) = parse_page_info_sid_ssid(html).unwrap();
        assert_eq!(sid, "54880976");
        assert_eq!(ssid, "54880976");
        assert_eq!(nick, "阿哲");
        assert_eq!(name, "唱歌");

        let jp = parse_jsonp_object(r#"({"code":0,"hls":"https://hls.yy.test/a.m3u8"})"#).unwrap();
        assert_eq!(jp["code"], 0);
    }
}
