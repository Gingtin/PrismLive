use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::Value;

use crate::crypto::{base64_decode, md5_hex, percent_encode_component};
use crate::{DomainClassifier, LiveSite};

pub const HUYA_HYSDK_USER_AGENT: &str =
    "HYSDK(Windows,30000002)_APP(pc_exe&7060000&official)_SDK(trans&2.32.3.5646)";
pub const HUYA_DANMAKU_CDN_ENDPOINT: &str = "wss://cdnws.api.huya.com";
pub const HUYA_DANMAKU_ENDPOINT: &str = "wss://wsapi.huya.com";
const HUYA_SEARCH_UA: &str = "Mozilla/5.0 (Linux; Android 11; Pixel 5) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/90.0.4430.91 Mobile Safari/537.36 Edg/117.0.0.0";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn json_u64(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_i64().and_then(|n| u64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
}

/// Rotates the low 32 bits of `uid` left by 8, preserving the high 32 bits.
pub fn rotate_uid(uid: u64) -> u64 {
    let low = (uid & 0xFFFF_FFFF) as u32;
    let rotated = low.rotate_left(8);
    (uid & 0xFFFF_FFFF_0000_0000) | u64::from(rotated)
}

fn parse_query_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|seg| !seg.is_empty())
        .map(|seg| match seg.split_once('=') {
            Some((k, v)) => (k.to_string(), v.to_string()),
            None => (seg.to_string(), String::new()),
        })
        .collect()
}

fn find_query_decoded(pairs: &[(String, String)], key: &str) -> Option<String> {
    let raw = pairs.iter().find(|(k, _)| k == key)?.1.as_str();
    let decoded = url::form_urlencoded::parse(format!("v={raw}").as_bytes())
        .find(|(k, _)| k == "v")
        .map(|(_, v)| v.into_owned())?;
    Some(decoded.trim().to_string())
}

fn replace_query_param(query: &str, key: &str, value: Option<&str>) -> String {
    let mut out = Vec::new();
    let mut replaced = false;
    for seg in query.split('&') {
        if seg.is_empty() {
            continue;
        }
        let k = seg.split_once('=').map(|(k, _)| k).unwrap_or(seg);
        if k != key {
            out.push(seg.to_string());
            continue;
        }
        if !replaced {
            if let Some(v) = value {
                out.push(format!("{key}={v}"));
            }
            replaced = true;
        }
    }
    if !replaced {
        if let Some(v) = value {
            out.push(format!("{key}={v}"));
        }
    }
    out.join("&")
}

/// Signs a Huya `AntiCode` for `stream_name` as `uid` at `now_ms`.
/// Enforces `wsTime + 300s` expiry guard and never extends an expired token.
pub fn sign_anti_code(
    anti_code: &str,
    stream_name: &str,
    uid: u64,
    now_ms_val: i64,
) -> PrismResult<String> {
    let pairs = parse_query_pairs(anti_code);
    let fm = find_query_decoded(&pairs, "fm").unwrap_or_default();
    if fm.is_empty() {
        return Ok(anti_code.to_string());
    }
    if uid == 0 {
        return Err(PrismError::Parse {
            platform: "huya".to_string(),
            message: "sign_anti_code: zero signing uid".to_string(),
        });
    }
    let ctype = find_query_decoded(&pairs, "ctype")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "huya_webh5".to_string());
    let platform = find_query_decoded(&pairs, "t")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "100".to_string());
    let wap = platform == "103";
    let fs = find_query_decoded(&pairs, "fs").unwrap_or_else(|| "bgct".to_string());
    let ws_time = find_query_decoded(&pairs, "wsTime")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let ws_seconds = i64::from_str_radix(&ws_time, 16).map_err(|_| PrismError::Parse {
        platform: "huya".to_string(),
        message: "sign_anti_code: invalid hexadecimal wsTime".to_string(),
    })?;
    if now_ms_val / 1000 > ws_seconds.saturating_add(300) {
        return Err(PrismError::SecurityPolicy(
            "huya AntiCode expired (past wsTime + 300s)".to_string(),
        ));
    }

    let tpl_bytes = base64_decode(&fm)?;
    let template = String::from_utf8(tpl_bytes).map_err(|_| PrismError::Parse {
        platform: "huya".to_string(),
        message: "sign_anti_code: fm template not UTF-8".to_string(),
    })?;
    for marker in ["$0", "$1", "$2", "$3"] {
        if !template.contains(marker) {
            return Err(PrismError::Parse {
                platform: "huya".to_string(),
                message: format!("sign_anti_code: fm template missing {marker}"),
            });
        }
    }

    let seq_id = uid.saturating_add(u64::try_from(now_ms_val.max(0)).unwrap_or(0));
    let hash = md5_hex(format!("{seq_id}|{ctype}|{platform}").as_bytes());
    let rotated = rotate_uid(uid);
    let secret_raw = template
        .replacen("$0", &if wap { uid } else { rotated }.to_string(), 1)
        .replacen("$1", stream_name, 1)
        .replacen("$2", &hash, 1)
        .replacen("$3", &ws_time, 1);
    let ws_secret = md5_hex(secret_raw.as_bytes());

    let mut output: Vec<(String, String)> = pairs
        .into_iter()
        .filter(|(k, _)| {
            !matches!(
                k.as_str(),
                "wsSecret" | "seqid" | "u" | "uid" | "uuid" | "fm"
            )
        })
        .map(|(k, v)| (k.clone(), format!("{k}={v}")))
        .collect();

    let mut put = |k: &str, v: String| {
        let entry = (
            k.to_string(),
            format!("{k}={}", percent_encode_component(&v)),
        );
        if let Some(pos) = output.iter().position(|(ek, _)| ek == k) {
            output[pos] = entry;
        } else {
            output.push(entry);
        }
    };

    put("wsSecret", ws_secret);
    put("wsTime", ws_time);
    put("seqid", seq_id.to_string());
    put("ctype", ctype);
    put("ver", "1".to_string());
    put("fs", fs);
    put("t", platform);
    if wap {
        let uuid = (seq_id % 0xFFFF_FFFF) as u32;
        put("uid", uid.to_string());
        put("uuid", uuid.to_string());
    } else {
        put("u", rotated.to_string());
    }

    Ok(output
        .into_iter()
        .map(|(_, raw)| raw)
        .collect::<Vec<_>>()
        .join("&"))
}

fn secure_huya_base(base: &str) -> String {
    if let Some(rest) = base.strip_prefix("http://") {
        if rest.contains("huya.com") {
            return format!("https://{rest}");
        }
    }
    base.to_string()
}

fn media_headers(room_id: &str, cookie: &str) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    headers.insert("user-agent".to_string(), HUYA_HYSDK_USER_AGENT.to_string());
    headers.insert("origin".to_string(), "https://www.huya.com".to_string());
    headers.insert(
        "referer".to_string(),
        format!("https://www.huya.com/{room_id}"),
    );
    if !cookie.trim().is_empty() {
        headers.insert("cookie".to_string(), cookie.trim().to_string());
    }
    headers
}

/// Parses Huya `profileRoom` JSON into `(RoomSnapshot, PlayResolution)`.
pub fn parse_profile_room_json(
    body: &str,
    requested_id: &str,
    now_ms_val: i64,
    quality_id: Option<&str>,
    cookie: &str,
) -> PrismResult<(RoomSnapshot, PlayResolution)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "huya".to_string(),
        message: format!("profileRoom: invalid json: {e}"),
    })?;
    let status = root.get("status").and_then(json_i64).unwrap_or(0);
    if status != 200 {
        let msg = root.get("message").and_then(Value::as_str).unwrap_or("");
        return Err(PrismError::Parse {
            platform: "huya".to_string(),
            message: format!("profileRoom: status {status} {msg}")
                .trim()
                .to_string(),
        });
    }
    let data = root.get("data").ok_or_else(|| PrismError::Parse {
        platform: "huya".to_string(),
        message: "profileRoom: missing data".to_string(),
    })?;
    let live_status = data
        .get("liveStatus")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_uppercase();
    let is_live_raw = live_status == "ON";
    let live_data = data.get("liveData").unwrap_or(&Value::Null);
    let profile_info = data.get("profileInfo").unwrap_or(&Value::Null);

    let title = live_data
        .get("introduction")
        .or_else(|| live_data.get("roomName"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let creator_name = profile_info
        .get("nick")
        .and_then(Value::as_str)
        .unwrap_or(requested_id)
        .to_string();
    let category = live_data
        .get("gameFullName")
        .and_then(Value::as_str)
        .unwrap_or("");
    let cover_url = live_data
        .get("screenshot")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    // Qualities from liveData.bitRateInfo or stream.flv.rateArray
    let mut qualities = Vec::new();
    let mut seen_rates = HashSet::new();
    let raw_rates: Vec<Value> =
        if let Some(arr) = live_data.get("bitRateInfo").and_then(Value::as_array) {
            arr.clone()
        } else if let Some(s) = live_data.get("bitRateInfo").and_then(Value::as_str) {
            serde_json::from_str::<Vec<Value>>(s).unwrap_or_default()
        } else {
            data.get("stream")
                .and_then(|s| s.get("flv"))
                .and_then(|f| f.get("rateArray"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };

    for item in &raw_rates {
        let Some(rate) = item.get("iBitRate").and_then(json_i64).filter(|&r| r >= 0) else {
            continue;
        };
        if !seen_rates.insert(rate) {
            continue;
        }
        let label = item
            .get("sDisplayName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(if rate == 0 { "原画" } else { "高清" })
            .to_string();
        let sort_order = if rate == 0 {
            i32::MAX
        } else {
            i32::try_from(rate).unwrap_or(i32::MAX - 1)
        };
        qualities.push(PlayQuality {
            id: rate.to_string(),
            label,
            sort_order,
            codec: None,
        });
    }
    if qualities.is_empty() && is_live_raw {
        qualities.push(PlayQuality {
            id: "0".to_string(),
            label: "原画".to_string(),
            sort_order: i32::MAX,
            codec: None,
        });
    }
    qualities.sort_by_key(|a| std::cmp::Reverse(a.sort_order));

    let chosen_rate = quality_id
        .and_then(|q| q.parse::<i64>().ok())
        .or_else(|| qualities.first().and_then(|q| q.id.parse::<i64>().ok()))
        .unwrap_or(0);

    let mut lines = Vec::new();
    let profile_uid = profile_info.get("uid").and_then(json_u64).unwrap_or(0);
    if is_live_raw {
        if let Some(stream) = data.get("stream") {
            let bases = stream
                .get("baseSteamInfoList")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let headers = media_headers(requested_id, cookie);

            for (fmt, key, url_key, code_key, ext) in [
                (StreamFormat::Flv, "flv", "sFlvUrl", "sFlvAntiCode", "flv"),
                (StreamFormat::Hls, "hls", "sHlsUrl", "sHlsAntiCode", "m3u8"),
            ] {
                let Some(multi) = stream
                    .get(key)
                    .and_then(|g| g.get("multiLine"))
                    .and_then(Value::as_array)
                else {
                    continue;
                };
                for item in multi {
                    let Some(cdn) = item.get("cdnType").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(base) = bases
                        .iter()
                        .find(|b| b.get("sCdnType").and_then(Value::as_str) == Some(cdn))
                    else {
                        continue;
                    };
                    let Some(raw_url) = base.get(url_key).and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(stream_name) = base.get("sStreamName").and_then(Value::as_str) else {
                        continue;
                    };
                    let anti_code = base.get(code_key).and_then(Value::as_str).unwrap_or("");
                    let presenter_uid = base
                        .get("lPresenterUid")
                        .and_then(json_u64)
                        .filter(|&u| u > 0)
                        .or(if profile_uid > 0 {
                            Some(profile_uid)
                        } else {
                            None
                        })
                        .unwrap_or(14_639_541_627);
                    let signed = sign_anti_code(anti_code, stream_name, presenter_uid, now_ms_val)
                        .unwrap_or_else(|_| anti_code.to_string());
                    let ratio_val = if chosen_rate > 0 {
                        Some(chosen_rate.to_string())
                    } else {
                        None
                    };
                    let with_ratio = replace_query_param(&signed, "ratio", ratio_val.as_deref());
                    let secure = secure_huya_base(raw_url);
                    let base_trimmed = secure.trim_end_matches('/');

                    if fmt == StreamFormat::Flv {
                        for (codec_code, codec_name) in [("264", "avc"), ("265", "hevc")] {
                            let q = replace_query_param(&with_ratio, "codec", Some(codec_code));
                            lines.push(PlayLine {
                                line_id: format!("{cdn}|flv|{codec_name}"),
                                url: format!("{base_trimmed}/{stream_name}.{ext}?{q}"),
                                format: StreamFormat::Flv,
                                codec: Some(codec_name.to_string()),
                                headers: headers.clone(),
                                expires_at_ms: None,
                            });
                        }
                    } else {
                        let q = replace_query_param(&with_ratio, "codec", Some("264"));
                        lines.push(PlayLine {
                            line_id: format!("{cdn}|hls|avc"),
                            url: format!("{base_trimmed}/{stream_name}.{ext}?{q}"),
                            format: StreamFormat::Hls,
                            codec: Some("avc".to_string()),
                            headers: headers.clone(),
                            expires_at_ms: None,
                        });
                    }
                }
            }
        }
    }

    // Retire stale live state for frozen rooms reporting liveStatus="ON" with zero stream descriptors.
    let is_live = if is_live_raw
        && data.get("stream").is_some()
        && lines.is_empty()
        && raw_rates.is_empty()
    {
        false
    } else {
        is_live_raw
    };

    let snapshot = RoomSnapshot {
        platform_id: "huya".to_string(),
        room_id: requested_id.to_string(),
        title: title.clone(),
        creator_name,
        cover_url,
        is_live,
        domain: DomainClassifier::classify(category, std::slice::from_ref(&title)),
        aspect: AspectProfile::Auto,
        language: Some("zh".to_string()),
        content_rating: ContentRating::General,
        tags: if category.is_empty() {
            vec![]
        } else {
            vec![category.to_string()]
        },
        metadata: BTreeMap::new(),
    };

    let resolution = PlayResolution {
        platform_id: "huya".to_string(),
        room_id: requested_id.to_string(),
        applied_quality_id: chosen_rate.to_string(),
        qualities,
        lines,
    };
    Ok((snapshot, resolution))
}

/// Parses Huya `getLiveListByPage` popular JSON.
pub fn parse_popular_json(body: &str) -> PrismResult<LiveRoomPage> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "huya".to_string(),
        message: format!("getLiveListByPage: invalid json: {e}"),
    })?;
    let data = root.get("data").ok_or_else(|| PrismError::Parse {
        platform: "huya".to_string(),
        message: "getLiveListByPage: missing data".to_string(),
    })?;
    let list = data
        .get("datas")
        .and_then(Value::as_array)
        .ok_or_else(|| PrismError::Parse {
            platform: "huya".to_string(),
            message: "getLiveListByPage: missing datas".to_string(),
        })?;
    let mut rooms = Vec::new();
    for item in list {
        let Some(room_id) = item.get("profileRoom").and_then(|v| {
            v.as_str()
                .map(ToString::to_string)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        }) else {
            continue;
        };
        let title = item
            .get("introduction")
            .or_else(|| item.get("roomName"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let creator_name = item
            .get("nick")
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();
        let category = item
            .get("gameFullName")
            .and_then(Value::as_str)
            .unwrap_or("");
        let cover_url = item
            .get("screenshot")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        rooms.push(RoomSnapshot {
            platform_id: "huya".to_string(),
            room_id,
            title: title.clone(),
            creator_name,
            cover_url,
            is_live: true,
            domain: DomainClassifier::classify(category, std::slice::from_ref(&title)),
            aspect: AspectProfile::Auto,
            language: Some("zh".to_string()),
            content_rating: ContentRating::General,
            tags: if category.is_empty() {
                vec![]
            } else {
                vec![category.to_string()]
            },
            metadata: BTreeMap::new(),
        });
    }
    let page = data.get("page").and_then(json_i64).unwrap_or(1);
    let total_page = data.get("totalPage").and_then(json_i64).unwrap_or(0);
    let has_more = !rooms.is_empty() && (total_page == 0 || page < total_page);
    Ok(LiveRoomPage { rooms, has_more })
}

/// Async live adapter for Huya.
pub struct HuyaAdapter {
    client: Arc<StealthTlsClient>,
    mp_base: String,
    www_base: String,
}

impl HuyaAdapter {
    pub fn new(client: Arc<StealthTlsClient>) -> Self {
        Self::with_base_urls(client, "https://mp.huya.com", "https://www.huya.com")
    }

    pub fn with_base_urls(
        client: Arc<StealthTlsClient>,
        mp_base: impl Into<String>,
        www_base: impl Into<String>,
    ) -> Self {
        Self {
            client,
            mp_base: mp_base.into().trim_end_matches('/').to_string(),
            www_base: www_base.into().trim_end_matches('/').to_string(),
        }
    }

    async fn fetch_profile_raw(
        &self,
        room_id: &str,
        cookie: &str,
    ) -> PrismResult<(String, String)> {
        let rid = HuyaSite.parse_room_id(room_id)?;
        let url = format!(
            "{}/cache.php?m=Live&do=profileRoom&roomid={}",
            self.mp_base,
            percent_encode_component(&rid)
        );
        let mut headers = HashMap::new();
        headers.insert("user-agent".to_string(), HUYA_HYSDK_USER_AGENT.to_string());
        headers.insert("referer".to_string(), format!("{}/{rid}", self.www_base));
        if !cookie.trim().is_empty() {
            headers.insert("cookie".to_string(), cookie.trim().to_string());
        }
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers,
                None,
                "huya",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "huya".to_string(),
            message: format!("profileRoom: invalid UTF-8: {e}"),
        })?;
        Ok((rid, text))
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let ck = cookie.unwrap_or("");
        let (rid, text) = self.fetch_profile_raw(room_id, ck).await?;
        Ok(parse_profile_room_json(&text, &rid, now_ms(), None, ck)?.0)
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        quality_id: Option<&str>,
        cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let ck = cookie.unwrap_or("");
        let (rid, text) = self.fetch_profile_raw(room_id, ck).await?;
        Ok(parse_profile_room_json(&text, &rid, now_ms(), quality_id, ck)?.1)
    }

    pub async fn fetch_popular(&self, page: u32) -> PrismResult<LiveRoomPage> {
        let p = page.max(1);
        let url = format!(
            "{}/cache.php?m=LiveList&do=getLiveListByPage&tagAll=0&page={p}",
            self.www_base
        );
        let mut headers = HashMap::new();
        headers.insert("user-agent".to_string(), HUYA_HYSDK_USER_AGENT.to_string());
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers,
                None,
                "huya",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "huya".to_string(),
            message: format!("getLiveListByPage: invalid UTF-8: {e}"),
        })?;
        parse_popular_json(&text)
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let (rid, text) = self
            .fetch_profile_raw(room_id, cookie.unwrap_or(""))
            .await?;
        let root: Value = serde_json::from_str(&text).map_err(|e| PrismError::Parse {
            platform: "huya".to_string(),
            message: format!("profileRoom invalid json: {e}"),
        })?;
        let uid = root
            .get("data")
            .and_then(|d| d.get("profileInfo"))
            .and_then(|p| p.get("uid"))
            .and_then(json_u64)
            .filter(|&u| u > 0)
            .ok_or_else(|| PrismError::Parse {
                platform: "huya".to_string(),
                message: format!("room `{rid}` missing profileInfo.uid"),
            })?;
        Ok(DanmakuEndpoint {
            platform_id: "huya".to_string(),
            room_id: rid,
            urls: vec![
                HUYA_DANMAKU_CDN_ENDPOINT.to_string(),
                HUYA_DANMAKU_ENDPOINT.to_string(),
            ],
            token: String::new(),
            uid,
            buvid: String::new(),
            headers: BTreeMap::new(),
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
        let rows = 20u32;
        let start = (page.max(1) - 1) * rows;
        let url = format!(
            "https://search.cdn.huya.com/?m=Search&do=getSearchContent&q={}&uid=0&v=4&typ=-5&livestate=0&rows={rows}&start={start}",
            percent_encode_component(trimmed)
        );
        let mut headers = HashMap::new();
        headers.insert("user-agent".to_string(), HUYA_SEARCH_UA.to_string());
        let resp = self
            .client
            .send_request_full(
                Method::GET,
                &url,
                &headers,
                None,
                "huya",
                NetworkMode::Direct,
            )
            .await?;
        let text = String::from_utf8(resp.body.to_vec()).map_err(|e| PrismError::Parse {
            platform: "huya".to_string(),
            message: format!("search: invalid UTF-8: {e}"),
        })?;
        parse_search_json(&text, start as usize, rows as usize)
    }
}

/// Parses Huya `getSearchContent&v=4` live search results.
pub fn parse_search_json(body: &str, start: usize, rows: usize) -> PrismResult<LiveRoomPage> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "huya".to_string(),
        message: format!("getSearchContent: invalid json: {e}"),
    })?;
    let response = root.get("response").ok_or_else(|| PrismError::Parse {
        platform: "huya".to_string(),
        message: "getSearchContent: missing response".to_string(),
    })?;
    let docs = response
        .get("3")
        .and_then(|v| v.get("docs"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let streamers = response
        .get("1")
        .and_then(|v| v.get("docs"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let skip = if docs.len() > rows {
        start.min(docs.len())
    } else {
        0
    };
    let mut seen = HashSet::new();
    let mut rooms = Vec::new();
    for (idx, doc) in docs.iter().enumerate() {
        let uid = doc.get("uid").and_then(json_u64);
        let yyid = doc.get("yyid").and_then(json_u64);
        let mapped_id = if let (Some(u), Some(y)) = (uid, yyid) {
            streamers
                .iter()
                .find(|s| {
                    s.get("uid").and_then(json_u64) == Some(u)
                        && s.get("yyid").and_then(json_u64) == Some(y)
                })
                .and_then(|s| s.get("room_id"))
        } else {
            None
        };
        let room_val = mapped_id.or_else(|| doc.get("room_id"));
        let Some(room_id) = room_val.and_then(|v| {
            v.as_str()
                .map(ToString::to_string)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        }) else {
            continue;
        };
        if !seen.insert(room_id.clone()) || idx < skip {
            continue;
        }
        let title = doc
            .get("game_introduction")
            .or_else(|| doc.get("game_roomName"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let creator_name = doc
            .get("game_nick")
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();
        let category = doc.get("gameName").and_then(Value::as_str).unwrap_or("");
        let cover_url = doc
            .get("game_screenshot")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        rooms.push(RoomSnapshot {
            platform_id: "huya".to_string(),
            room_id,
            title: title.clone(),
            creator_name,
            cover_url,
            is_live: true,
            domain: DomainClassifier::classify(category, &[title]),
            aspect: AspectProfile::Auto,
            language: Some("zh".to_string()),
            content_rating: ContentRating::General,
            tags: if category.is_empty() {
                vec![]
            } else {
                vec![category.to_string()]
            },
            metadata: BTreeMap::new(),
        });
    }
    let has_more = docs.len() >= rows;
    Ok(LiveRoomPage { rooms, has_more })
}

pub struct HuyaSite;

impl HuyaSite {
    /// Normalizes a Huya room payload (either `roomInfo.tLiveInfo` or flattened room JSON).
    pub fn parse_room_json(json_str: &str) -> PrismResult<RoomSnapshot> {
        let root: Value = serde_json::from_str(json_str).map_err(|e| PrismError::Parse {
            platform: "huya".to_string(),
            message: format!("invalid json: {e}"),
        })?;

        let live_info = root
            .get("roomInfo")
            .and_then(|r| r.get("tLiveInfo"))
            .unwrap_or(&root);

        let room_id = live_info
            .get("lProfileRoom")
            .or_else(|| live_info.get("profileRoom"))
            .or_else(|| live_info.get("room_id"))
            .and_then(|v| {
                v.as_str()
                    .map(ToString::to_string)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .ok_or_else(|| PrismError::Parse {
                platform: "huya".to_string(),
                message: "missing `lProfileRoom`/`room_id`".to_string(),
            })?;

        let title = live_info
            .get("sIntroduction")
            .or_else(|| live_info.get("sRoomName"))
            .or_else(|| live_info.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let creator_name = live_info
            .get("sNick")
            .or_else(|| live_info.get("nick"))
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();

        let is_live = root
            .get("roomInfo")
            .and_then(|r| r.get("eLiveStatus"))
            .or_else(|| live_info.get("eLiveStatus"))
            .or_else(|| live_info.get("isLive"))
            .map(|v| v.as_i64() == Some(2) || v.as_bool() == Some(true))
            .unwrap_or(false);

        let category = live_info
            .get("sGameFullName")
            .or_else(|| live_info.get("gameFullName"))
            .and_then(Value::as_str)
            .unwrap_or("");

        let domain = DomainClassifier::classify(category, std::slice::from_ref(&title));

        let screen_type = live_info.get("iScreenType").and_then(Value::as_i64);
        let aspect = match screen_type {
            Some(1) => AspectProfile::Portrait9x16,
            Some(0) => AspectProfile::Landscape16x9,
            _ => AspectProfile::Auto,
        };

        Ok(RoomSnapshot {
            platform_id: "huya".to_string(),
            room_id,
            title,
            creator_name,
            cover_url: live_info
                .get("sScreenshot")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            is_live,
            domain,
            aspect,
            language: Some("zh".to_string()),
            content_rating: ContentRating::General,
            tags: if category.is_empty() {
                vec![]
            } else {
                vec![category.to_string()]
            },
            metadata: BTreeMap::new(),
        })
    }
}

impl LiveSite for HuyaSite {
    fn platform_id(&self) -> &'static str {
        "huya"
    }

    fn display_name(&self) -> &'static str {
        "虎牙"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "huya.com" && !host.ends_with(".huya.com") {
            return None;
        }
        let seg = parsed.path_segments()?.find(|s| !s.is_empty())?;
        if matches!(seg, "g" | "l" | "m" | "myfollow" | "download") {
            return None;
        }
        let rid: String = seg
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if rid.is_empty() {
            None
        } else {
            Some(rid)
        }
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim();
        if !trimmed.is_empty()
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "huya".to_string(),
            message: format!("invalid huya room id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core_types::ContentDomain;

    #[test]
    fn parses_huya_travel_and_portrait_room() {
        let fixture = r#"{
            "roomInfo": {
                "eLiveStatus": 2,
                "tLiveInfo": {
                    "lProfileRoom": 660000,
                    "sIntroduction": "川西高原自驾露营旅行",
                    "sNick": "阿远在路上",
                    "sGameFullName": "户外",
                    "iScreenType": 1
                }
            }
        }"#;
        let snap = HuyaSite::parse_room_json(fixture).unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.room_id, "660000");
        assert_eq!(snap.domain, ContentDomain::TravelOutdoor);
        assert_eq!(snap.aspect, AspectProfile::Portrait9x16);
    }

    #[test]
    fn rotate_uid_and_sign_anti_code_match_huya_contract() {
        assert_eq!(rotate_uid(0x1122_3344), 0x2233_4411);
        assert_eq!(rotate_uid(0x0000_0005_1122_3344), 0x0000_0005_2233_4411);

        // base64("$0_$1_$2_$3") == "JDBfJDFfJDJfJDM="
        let anti =
            "wsSecret=old&wsTime=67500000&fm=JDBfJDFfJDJfJDM=&ctype=huya_webh5&t=100&fs=bgct";
        let now_s: i64 = 0x6750_0010;
        let signed = sign_anti_code(anti, "stream123", 123456, now_s * 1000).unwrap();
        let expected_seq = 123456u64 + (now_s as u64) * 1000;
        let expected_hash = md5_hex(format!("{expected_seq}|huya_webh5|100").as_bytes());
        let expected_secret = md5_hex(
            format!(
                "{}_stream123_{}_67500000",
                rotate_uid(123456),
                expected_hash
            )
            .as_bytes(),
        );
        assert!(signed.contains(&format!("wsSecret={expected_secret}")));
        assert!(signed.contains(&format!("seqid={expected_seq}")));
        assert!(signed.contains(&format!("u={}", rotate_uid(123456))));
        assert!(!signed.contains("fm="));

        // Expired wsTime (+301s) must fail cleanly
        let expired_err = sign_anti_code(anti, "stream123", 123456, (0x6750_0000 + 301) * 1000);
        assert!(matches!(expired_err, Err(PrismError::SecurityPolicy(_))));
    }

    #[test]
    fn retires_frozen_room_and_exposes_dual_danmaku_endpoints() {
        assert_eq!(HUYA_DANMAKU_CDN_ENDPOINT, "wss://cdnws.api.huya.com");
        assert_eq!(HUYA_DANMAKU_ENDPOINT, "wss://wsapi.huya.com");

        let frozen = r#"{
            "status": 200,
            "data": {
                "liveStatus": "ON",
                "profileInfo": { "nick": "FrozenHost", "uid": 1001 },
                "liveData": { "introduction": "Old Title" },
                "stream": { "baseSteamInfoList": [], "flv": { "multiLine": [] }, "hls": { "multiLine": [] } }
            }
        }"#;
        let (snap, res) =
            parse_profile_room_json(frozen, "12345", 1_700_000_000_000, None, "").unwrap();
        assert!(
            !snap.is_live,
            "frozen room with empty stream must be retired to offline"
        );
        assert!(res.lines.is_empty());
    }
}
