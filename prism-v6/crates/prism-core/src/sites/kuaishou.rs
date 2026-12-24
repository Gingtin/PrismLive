//! Kuaishou Live (快手直播) adapter with balanced `__INITIAL_STATE__` extraction,
//! anonymous session bootstrap, H.264/HEVC tier parsing, and mobile comment feed endpoint.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::Value;
use tokio::sync::Mutex;

use crate::crypto::percent_encode_component;
use crate::{DomainClassifier, LiveSite};

pub const KUAISHOU_ORIGIN: &str = "https://live.kuaishou.com";
pub const KUAISHOU_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

fn is_room_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn json_truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        Some(Value::String(s)) => s.trim().eq_ignore_ascii_case("true") || s.trim() == "1",
        _ => false,
    }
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

fn web_headers(cookie: &str) -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("user-agent".to_string(), KUAISHOU_UA.to_string());
    h.insert(
        "accept".to_string(),
        "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8".to_string(),
    );
    h.insert("referer".to_string(), format!("{KUAISHOU_ORIGIN}/"));
    if !cookie.trim().is_empty() {
        h.insert("cookie".to_string(), cookie.trim().to_string());
    }
    h
}

fn media_headers(room_id: &str, cookie: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    h.insert("user-agent".to_string(), KUAISHOU_UA.to_string());
    h.insert("origin".to_string(), KUAISHOU_ORIGIN.to_string());
    h.insert(
        "referer".to_string(),
        format!("{KUAISHOU_ORIGIN}/u/{room_id}"),
    );
    if !cookie.trim().is_empty() {
        h.insert("cookie".to_string(), cookie.trim().to_string());
    }
    h
}

/// Extracts `window.__INITIAL_STATE__ = { ... }` converting bare `undefined` tokens to `null`.
pub fn extract_initial_state_json(html: &str) -> PrismResult<Value> {
    let marker = "window.__INITIAL_STATE__";
    let start_idx = html.find(marker).ok_or_else(|| {
        if html.contains("captcha") || html.contains("验证码") || html.contains("滑块") {
            PrismError::SecurityPolicy(
                "kuaishou room page returned verification challenge".to_string(),
            )
        } else {
            PrismError::Parse {
                platform: "kuaishou".to_string(),
                message: "room page missing window.__INITIAL_STATE__".to_string(),
            }
        }
    })?;
    let after = &html[start_idx + marker.len()..];
    let eq = after.find('=').ok_or_else(|| PrismError::Parse {
        platform: "kuaishou".to_string(),
        message: "missing `=` after __INITIAL_STATE__".to_string(),
    })?;
    let obj_area = &after[eq + 1..];
    let brace = obj_area.find('{').ok_or_else(|| PrismError::Parse {
        platform: "kuaishou".to_string(),
        message: "missing `{` for __INITIAL_STATE__".to_string(),
    })?;
    let src = &obj_area[brace..];
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len().min(512 * 1024));
    let mut i = 0usize;
    let mut depth = 0i32;
    let mut in_str = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            let ch = src[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            if b == b'\\' && i + 1 < bytes.len() {
                i += ch.len_utf8();
                let next_ch = src[i..].chars().next().unwrap_or('\0');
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
        if b == b'{' || b == b'[' {
            depth += 1;
            out.push(b as char);
            i += 1;
            continue;
        }
        if b == b'}' || b == b']' {
            depth -= 1;
            out.push(b as char);
            i += 1;
            if depth == 0 {
                return serde_json::from_str(&out).map_err(|e| PrismError::Parse {
                    platform: "kuaishou".to_string(),
                    message: format!("__INITIAL_STATE__ invalid json: {e}"),
                });
            }
            continue;
        }
        if bytes[i..].starts_with(b"undefined") {
            let prev_ident = i > 0
                && (bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i - 1] == b'_'
                    || bytes[i - 1] == b'$');
            let next_ident = i + 9 < bytes.len()
                && (bytes[i + 9].is_ascii_alphanumeric()
                    || bytes[i + 9] == b'_'
                    || bytes[i + 9] == b'$');
            if !prev_ident && !next_ident {
                out.push_str("null");
                i += 9;
                continue;
            }
        }
        let ch = src[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    Err(PrismError::Parse {
        platform: "kuaishou".to_string(),
        message: "unterminated __INITIAL_STATE__ JSON object".to_string(),
    })
}

fn representations(descriptor: &Value) -> Vec<&Value> {
    if let Some(arr) = descriptor
        .get("adaptationSet")
        .and_then(|s| s.get("representation"))
        .and_then(Value::as_array)
    {
        return arr.iter().collect();
    }
    if let Some(arr) = descriptor.get("representation").and_then(Value::as_array) {
        return arr.iter().collect();
    }
    vec![]
}

fn parse_play_urls(
    play_urls: Option<&Value>,
    room_id: &str,
    cookie: &str,
) -> Vec<(PlayQuality, Vec<PlayLine>)> {
    let Some(root) = play_urls else {
        return vec![];
    };
    let descriptors: Vec<&Value> = match root {
        Value::Array(arr) => arr.iter().collect(),
        Value::Object(_) => vec![root],
        _ => return vec![],
    };
    let m_hdrs = media_headers(room_id, cookie);
    let mut tiers: BTreeMap<String, (PlayQuality, Vec<PlayLine>)> = BTreeMap::new();
    for desc in descriptors {
        for (key, codec) in [
            ("h264", "avc"),
            ("avc", "avc"),
            ("hevc", "hevc"),
            ("h265", "hevc"),
        ] {
            let Some(sub) = desc.get(key) else {
                continue;
            };
            let reps = representations(sub);
            if reps.is_empty() {
                continue;
            }
            for rep in reps {
                let Some(url) = rep
                    .get("url")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
                else {
                    continue;
                };
                let sort = rep
                    .get("level")
                    .or_else(|| rep.get("bitrate"))
                    .and_then(json_i64)
                    .unwrap_or(0) as i32;
                let base_name = rep
                    .get("name")
                    .or_else(|| rep.get("shortName"))
                    .or_else(|| rep.get("qualityType"))
                    .and_then(Value::as_str)
                    .unwrap_or("清晰度");
                let label = if codec == "hevc" {
                    format!("{base_name} · H.265")
                } else {
                    base_name.to_string()
                };
                let tid = format!("{base_name}|{codec}|{sort}");
                let fmt = if url.to_ascii_lowercase().contains(".m3u8") {
                    StreamFormat::Hls
                } else {
                    StreamFormat::Flv
                };
                let line_id = url::Url::parse(url)
                    .ok()
                    .and_then(|u| u.host_str().map(ToString::to_string))
                    .unwrap_or_else(|| "cdn".to_string());
                let entry = tiers.entry(tid.clone()).or_insert_with(|| {
                    (
                        PlayQuality {
                            id: tid,
                            label,
                            sort_order: if codec == "avc" {
                                sort.saturating_add(1_000_000)
                            } else {
                                sort
                            },
                            codec: Some(codec.to_string()),
                        },
                        Vec::new(),
                    )
                });
                if entry.1.iter().all(|l| l.url != url) {
                    entry.1.push(PlayLine {
                        line_id,
                        url: url.to_string(),
                        format: fmt,
                        codec: Some(codec.to_string()),
                        headers: m_hdrs.clone(),
                        expires_at_ms: None,
                    });
                }
            }
            if codec == "avc" {
                break;
            }
        }
    }
    let mut out: Vec<(PlayQuality, Vec<PlayLine>)> = tiers.into_values().collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.0.sort_order));
    out
}

type KuaishouParsedRoom = (
    RoomSnapshot,
    Vec<(PlayQuality, Vec<PlayLine>)>,
    Option<String>,
);

pub fn parse_room_state_json(
    state: &Value,
    requested_id: &str,
    cookie: &str,
) -> PrismResult<KuaishouParsedRoom> {
    let item = state
        .get("liveroom")
        .and_then(|l| l.get("playList"))
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .ok_or_else(|| PrismError::Parse {
            platform: "kuaishou".to_string(),
            message: "missing liveroom.playList[0]".to_string(),
        })?;
    if let Some(err) = item.get("errorType").filter(|v| !v.is_null()) {
        let code = err
            .get("type")
            .and_then(json_i64)
            .or_else(|| json_i64(err))
            .unwrap_or(-1);
        if code == 22 {
            return Err(PrismError::NotFound(format!(
                "kuaishou room `{requested_id}` not found"
            )));
        }
        return Err(PrismError::SecurityPolicy(format!(
            "kuaishou room `{requested_id}` refused: errorType={code}"
        )));
    }
    let author = item.get("author").unwrap_or(&Value::Null);
    let stream = item.get("liveStream").unwrap_or(&Value::Null);
    let game = item.get("gameInfo").unwrap_or(&Value::Null);
    let is_live = json_truthy(item.get("isLiving"));
    let live_stream_id = stream
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let area = game.get("name").and_then(Value::as_str).unwrap_or("");
    let nick = author
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(requested_id)
        .to_string();
    let title = stream
        .get("caption")
        .or_else(|| author.get("description"))
        .and_then(Value::as_str)
        .unwrap_or(&nick)
        .to_string();
    let tiers = parse_play_urls(stream.get("playUrls"), requested_id, cookie);
    let mut metadata = BTreeMap::new();
    if let Some(ref sid) = live_stream_id {
        metadata.insert("live_stream_id".to_string(), sid.clone());
    }
    if is_live && tiers.is_empty() {
        metadata.insert("restriction".to_string(), "unplayable".to_string());
    }
    let snap = RoomSnapshot {
        platform_id: "kuaishou".to_string(),
        room_id: requested_id.to_string(),
        title: title.clone(),
        creator_name: nick,
        cover_url: normalize_img(stream.get("poster")),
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
        metadata,
    };
    Ok((snap, tiers, live_stream_id))
}

fn parse_card(item: &Value) -> Option<RoomSnapshot> {
    let author = item.get("author")?;
    let id = author.get("id").and_then(Value::as_str)?.trim();
    if id.is_empty() {
        return None;
    }
    let nick = author
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(id)
        .to_string();
    let title = item
        .get("caption")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| author.get("description").and_then(Value::as_str))
        .unwrap_or(&nick)
        .to_string();
    let area = item
        .get("gameInfo")
        .and_then(|g| g.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut metadata = BTreeMap::new();
    if let Some(sid) = item.get("id").and_then(Value::as_str) {
        metadata.insert("live_stream_id".to_string(), sid.to_string());
    }
    Some(RoomSnapshot {
        platform_id: "kuaishou".to_string(),
        room_id: id.to_string(),
        title: title.clone(),
        creator_name: nick,
        cover_url: normalize_img(item.get("poster")),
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

pub struct KuaishouAdapter {
    client: Arc<StealthTlsClient>,
    base_url: String,
    session_cookie: Mutex<Option<String>>,
}

impl KuaishouAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self::with_base_url(client, KUAISHOU_ORIGIN)
    }

    pub fn with_base_url(client: Arc<StealthTlsClient>, base_url: impl Into<String>) -> Self {
        Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            session_cookie: Mutex::new(None),
        }
    }

    async fn fetch_room_raw(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<(
        RoomSnapshot,
        Vec<(PlayQuality, Vec<PlayLine>)>,
        Option<String>,
        String,
    )> {
        let id = KuaishouSite.parse_room_id(room_id)?;
        let user_ck = cookie.unwrap_or("").trim();
        let active_ck = if !user_ck.is_empty() {
            user_ck.to_string()
        } else {
            self.session_cookie.lock().await.clone().unwrap_or_default()
        };
        let url = format!("{}/u/{}", self.base_url, percent_encode_component(&id));
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &web_headers(&active_ck),
                None,
                "kuaishou",
                NetworkMode::Direct,
            )
            .await?;
        let mut next_ck = active_ck;
        if user_ck.is_empty() && !resp.set_cookies.is_empty() {
            let mut pairs = Vec::new();
            for sc in &resp.set_cookies {
                if let Some(first) = sc.split(';').next() {
                    let trimmed = first.trim();
                    if let Some((k, v)) = trimmed.split_once('=') {
                        if !k.is_empty() && !v.is_empty() {
                            pairs.push(format!("{k}={v}"));
                        }
                    }
                }
            }
            if !pairs.is_empty() {
                let jar = pairs.join("; ");
                *self.session_cookie.lock().await = Some(jar.clone());
                next_ck = jar;
            }
        }
        let html = String::from_utf8_lossy(&resp.body);
        let state = extract_initial_state_json(&html)?;
        let (snap, tiers, lsid) = parse_room_state_json(&state, &id, user_ck)?;
        Ok((snap, tiers, lsid, next_ck))
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        Ok(self.fetch_room_raw(room_id, cookie).await?.0)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let (snap, tiers, _, _) = self.fetch_room_raw(room_id, cookie).await?;
        if !snap.is_live || tiers.is_empty() {
            return Err(PrismError::StreamUnavailable(format!(
                "kuaishou room `{}` is offline or has no playable streams",
                snap.room_id
            )));
        }
        let qualities: Vec<PlayQuality> = tiers.iter().map(|(q, _)| q.clone()).collect();
        let selected = quality_id
            .and_then(|qid| tiers.iter().find(|(q, _)| q.id == qid))
            .or_else(|| tiers.first());
        let (applied_quality_id, lines) = match selected {
            Some((q, l)) => (q.id.clone(), l.clone()),
            None => (String::new(), vec![]),
        };
        Ok(PlayResolution {
            platform_id: "kuaishou".to_string(),
            room_id: snap.room_id,
            applied_quality_id,
            qualities,
            lines,
        })
    }

    pub async fn fetch_popular(&self) -> PrismResult<LiveRoomPage> {
        let url = format!("{}/live_api/home/list", self.base_url);
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &web_headers(""),
                None,
                "kuaishou",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "kuaishou".to_string(),
            message: format!("home/list invalid json: {e}"),
        })?;
        let mut rooms = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if let Some(groups) = root
            .get("data")
            .and_then(|d| d.get("list"))
            .and_then(Value::as_array)
        {
            for g in groups {
                if let Some(infos) = g.get("gameLiveInfo").and_then(Value::as_array) {
                    for info in infos {
                        if let Some(lives) = info.get("liveInfo").and_then(Value::as_array) {
                            for item in lives {
                                if let Some(card) = parse_card(item) {
                                    if seen.insert(card.room_id.clone()) {
                                        rooms.push(card);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(LiveRoomPage {
            rooms,
            has_more: false,
        })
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
            "{}/live_api/search/author?keyword={}&page={}",
            self.base_url,
            percent_encode_component(trimmed),
            page.max(1)
        );
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &web_headers(""),
                None,
                "kuaishou",
                NetworkMode::Direct,
            )
            .await?;
        let root: Value = serde_json::from_slice(&resp.body).map_err(|e| PrismError::Parse {
            platform: "kuaishou".to_string(),
            message: format!("search/author invalid json: {e}"),
        })?;
        let data = root.get("data").unwrap_or(&Value::Null);
        let result = data.get("result").and_then(json_i64).unwrap_or(1);
        if result != 1 {
            return Err(PrismError::SecurityPolicy(format!(
                "kuaishou search refused: result={result}"
            )));
        }
        let list = data
            .get("list")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut rooms = Vec::new();
        for author in list {
            let Some(id) = author.get("id").and_then(Value::as_str) else {
                continue;
            };
            let name = author
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_string();
            let is_live = json_truthy(author.get("living"));
            rooms.push(RoomSnapshot {
                platform_id: "kuaishou".to_string(),
                room_id: id.to_string(),
                title: name.clone(),
                creator_name: name,
                cover_url: normalize_img(author.get("avatar")),
                is_live,
                domain: DomainClassifier::classify("", &[]),
                aspect: AspectProfile::Auto,
                language: Some("zh-CN".to_string()),
                content_rating: ContentRating::General,
                tags: vec![],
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
        let (_, _, lsid_opt, active_ck) = self.fetch_room_raw(room_id, cookie).await?;
        let lsid = lsid_opt.ok_or_else(|| PrismError::Parse {
            platform: "kuaishou".to_string(),
            message: format!("kuaishou room `{room_id}` missing liveStreamId for danmaku"),
        })?;
        let mut h = BTreeMap::new();
        h.insert(
            "user-agent".to_string(),
            "Mozilla/5.0 (Linux; Android 16; Mobile) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/139.0 Mobile Safari/537.36".to_string(),
        );
        h.insert(
            "referer".to_string(),
            "https://livev.m.chenzhongtech.com/".to_string(),
        );
        if !active_ck.is_empty() {
            h.insert("cookie".to_string(), active_ck);
        }
        Ok(DanmakuEndpoint {
            platform_id: "kuaishou".to_string(),
            room_id: lsid,
            urls: vec![
                "https://livev.m.chenzhongtech.com/wap/live/feed".to_string(),
                "https://m.gifshow.com/wap/live/feed".to_string(),
            ],
            token: String::new(),
            uid: 0,
            buvid: String::new(),
            headers: h,
        })
    }
}

pub struct KuaishouSite;

impl LiveSite for KuaishouSite {
    fn platform_id(&self) -> &'static str {
        "kuaishou"
    }

    fn display_name(&self) -> &'static str {
        "快手直播"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        if !parsed.host_str()?.eq_ignore_ascii_case("live.kuaishou.com") {
            return None;
        }
        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["u", id, ..] if is_room_id(id) => Some((*id).to_string()),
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
            platform: "kuaishou".to_string(),
            message: format!("invalid kuaishou room id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_balanced_initial_state_converting_undefined_only_outside_strings() {
        let html = r#"<script>window.__INITIAL_STATE__ = {"note":"keep undefined here","x":undefined,"liveroom":{"playList":[{"isLiving":true,"author":{"id":"3xabc","name":"Host"},"liveStream":{"id":"ls1","caption":"户外","playUrls":[{"h264":{"adaptationSet":{"representation":[{"name":"蓝光","level":50,"url":"https://pull.kuaishou.test/live.flv"}]}}}]}}]}};</script>"#;
        let state = extract_initial_state_json(html).unwrap();
        assert_eq!(state["note"], "keep undefined here");
        assert!(state["x"].is_null());
        let (snap, tiers, lsid) = parse_room_state_json(&state, "3xabc", "").unwrap();
        assert!(snap.is_live);
        assert_eq!(lsid.as_deref(), Some("ls1"));
        assert_eq!(tiers[0].1[0].url, "https://pull.kuaishou.test/live.flv");
    }
}
