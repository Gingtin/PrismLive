//! Bigo Live anonymous visitor WebSocket danmaku codec (`wss://wss.bigolive.tv/live/official/web`).

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};
use serde_json::{json, Value};

use crate::protocol::wire::{md5_hex, now_ms, now_secs, random_bytes, to_hex};

pub const WS_ENDPOINT: &str = "wss://wss.bigolive.tv/live/official/web";
pub const LINK_URL: &str = "https://ta.bigo.tv/official_website/studio/getWebSocketLink";

pub const CHALLENGE_URI: u32 = 256;
pub const ANSWER_URI: u32 = 79108;
pub const LOGIN_URI: u32 = 512279;
pub const LOGIN_REPLY_URI: u32 = 512535;
pub const ENTER_URI: u32 = 1304;
pub const ENTER_REPLY_URI: u32 = 1560;
pub const USERS_URI: u32 = 10776;
pub const USERS_REPLY_URI: u32 = 11032;
pub const TEXT_URI: u32 = 2584;
pub const AUDIENCE_URI: u32 = 10264;
pub const PING_URI: u32 = 791;
const GIFT_ORI_URI: &str = "760969";

#[derive(Debug, Clone)]
pub struct BigoVisitor {
    pub user_id: String,
    pub token: String,
    pub user_name: String,
    pub device_id: String,
}

#[derive(Debug, Default)]
pub struct BigoFrame {
    pub events: Vec<DanmakuEvent>,
    pub challenge: Option<String>,
    pub logged_in: bool,
    pub entered: bool,
    pub idle: bool,
    pub refusal: Option<String>,
}

pub fn make_device_id() -> String {
    const ALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let hash = to_hex(&random_bytes::<16>(b"bigo-dev-hash"));
    let tag_bytes = random_bytes::<6>(b"bigo-dev-tag");
    let mut tag = String::with_capacity(6);
    for b in tag_bytes {
        tag.push(ALPHA[(b as usize) % ALPHA.len()] as char);
    }
    format!("web_{hash}_{tag}_{}", now_ms())
}

pub fn parse_visitor(body: &str, fallback_device_id: &str) -> PrismResult<BigoVisitor> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "bigo".to_string(),
        message: format!("getWebSocketLink invalid json: {e}"),
    })?;
    if root.get("code").and_then(Value::as_i64) != Some(0) {
        return Err(PrismError::Parse {
            platform: "bigo".to_string(),
            message: format!("getWebSocketLink code={:?}", root.get("code")),
        });
    }
    let data = root
        .get("data")
        .and_then(Value::as_object)
        .ok_or_else(|| PrismError::Parse {
            platform: "bigo".to_string(),
            message: "getWebSocketLink missing data".to_string(),
        })?;
    let user_id = data
        .get("userId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| PrismError::Parse {
            platform: "bigo".to_string(),
            message: "getWebSocketLink missing userId".to_string(),
        })?;
    let token = data
        .get("uidToken")
        .and_then(Value::as_str)
        .map(|s| s.replace("###VER2", ""))
        .filter(|s| !s.is_empty() && s.bytes().all(|b| (0x21..=0x7e).contains(&b)))
        .ok_or_else(|| PrismError::Parse {
            platform: "bigo".to_string(),
            message: "getWebSocketLink missing uidToken".to_string(),
        })?;
    let user_name = data
        .get("userName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("0")
        .to_string();
    let device_id = data
        .get("deviceId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_device_id)
        .to_string();
    Ok(BigoVisitor {
        user_id: user_id.to_string(),
        token,
        user_name,
        device_id,
    })
}

pub fn answer_frame(challenge: &str, ts_secs: u64) -> String {
    let tail = if challenge.len() > 8 {
        &challenge[challenge.len() - 8..]
    } else {
        challenge
    };
    let sign = md5_hex(format!("60#4#5#{ts_secs}#1#1#1#1#{tail}").as_bytes());
    let body = json!({
        "appId": "60",
        "osType": "4",
        "clientVersion": "5",
        "timeStamp": ts_secs.to_string(),
        "nonce": "1",
        "reservedForSecurity": "1",
        "appSign": "1",
        "redundancy": "1",
        "sign": sign,
    });
    format!("{ANSWER_URI}{body}")
}

pub fn login_frame(visitor: &BigoVisitor) -> String {
    let body = json!({
        "uid": visitor.user_id,
        "cookie": visitor.token,
        "secret": "0",
        "userName": visitor.user_name,
        "deviceId": visitor.device_id,
        "userFlag": "0",
        "status": "0",
        "password": "0",
        "sdkVersion": "0",
        "displayType": "0",
        "pbVersion": "0",
        "lang": "cn",
        "loginLevel": "0",
        "clientVersionCode": "0",
        "clientType": "7",
        "clientOsVer": "0",
        "netConf": {
            "clientIp": "0",
            "proxySwitch": "0",
            "proxyTimestamp": "0",
            "mcc": "0",
            "mnc": "0",
            "countryCode": "CN"
        }
    });
    format!("{LOGIN_URI}{body}")
}

pub fn enter_frame(room_id: &str, visitor: &BigoVisitor) -> String {
    let body = json!({
        "secretKey": "0",
        "seqId": now_ms().to_string(),
        "roomId": room_id,
        "reserver": "1",
        "clientVersion": "0",
        "clientType": "7",
        "version": "15",
        "deviceid": visitor.device_id,
        "other": []
    });
    format!("{ENTER_URI}{body}")
}

pub fn users_frame(owner_id: &str, room_id: &str) -> String {
    let body = json!({
        "uid": owner_id,
        "seqId": now_ms().to_string(),
        "roomid": room_id,
        "contribution": "0",
        "enterTimestamp": "0",
        "number": "0",
        "ident": "0",
        "userGrade": "0",
        "version": "0",
        "lastUserBeanGrade": "0",
        "lastUserId": "0",
        "others": []
    });
    format!("{USERS_URI}{body}")
}

pub fn ping_frame() -> String {
    let body = json!({
        "status": "0",
        "seqid": now_ms().to_string(),
        "flag": "0",
        "roomId": "0",
        "ownerStatus": "0",
        "micUid": "0"
    });
    format!("{PING_URI}{body}")
}

fn scalar(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn decode_b64_json(raw: &str) -> Option<Value> {
    let mut s = raw.trim().to_string();
    while !s.len().is_multiple_of(4) {
        s.push('=');
    }
    let bytes = BASE64.decode(s.as_bytes()).ok()?;
    serde_json::from_slice::<Value>(&bytes).ok()
}

pub fn decode_frame(text: &str, room_id: &str) -> BigoFrame {
    let Some(brace) = text.find('{') else {
        return BigoFrame::default();
    };
    let Ok(body) = serde_json::from_str::<Value>(&text[brace..]) else {
        return BigoFrame::default();
    };
    if !body.is_object() {
        return BigoFrame::default();
    }
    let err_uri = body.get("errUri");
    let has_err_uri = err_uri.is_some_and(|v| match v {
        Value::Null | Value::Bool(false) => false,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_i64() != Some(0),
        _ => true,
    });
    if body.get("info").and_then(Value::as_str) == Some("unsigned") || has_err_uri {
        return BigoFrame {
            refusal: Some(format!("unsigned: {}", scalar(err_uri))),
            ..BigoFrame::default()
        };
    }
    let uri_digits: String = text[..brace]
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '\0')
        .collect();
    let Ok(uri) = uri_digits.parse::<u32>() else {
        return BigoFrame::default();
    };
    match uri {
        CHALLENGE_URI => {
            let ch = body
                .get("challenge")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            BigoFrame {
                challenge: ch,
                ..BigoFrame::default()
            }
        }
        LOGIN_REPLY_URI => {
            let res = scalar(body.get("res"));
            if res == "200" {
                BigoFrame {
                    logged_in: true,
                    ..BigoFrame::default()
                }
            } else {
                BigoFrame {
                    refusal: Some(format!("login: res {res}")),
                    ..BigoFrame::default()
                }
            }
        }
        ENTER_REPLY_URI => {
            let code = scalar(body.get("resCode"));
            if code != "200" {
                return BigoFrame {
                    refusal: Some(format!("enter: resCode {code}")),
                    ..BigoFrame::default()
                };
            }
            let sid = scalar(body.get("sid"));
            if sid.is_empty() || sid == "0" {
                BigoFrame {
                    idle: true,
                    ..BigoFrame::default()
                }
            } else {
                BigoFrame {
                    entered: true,
                    ..BigoFrame::default()
                }
            }
        }
        TEXT_URI => {
            let Some(payload) = body.get("payload").and_then(Value::as_object) else {
                return BigoFrame::default();
            };
            if scalar(body.get("oriUri")) == GIFT_ORI_URI {
                let p_room = scalar(payload.get("room_id"));
                let r = if p_room.is_empty() {
                    scalar(body.get("room_id"))
                } else {
                    p_room
                };
                if !room_id.is_empty() && r != room_id {
                    return BigoFrame::default();
                }
                let gname = scalar(payload.get("vgift_name")).trim().to_string();
                if gname.is_empty() {
                    return BigoFrame::default();
                }
                let cnt = scalar(payload.get("vgift_count"))
                    .parse::<u32>()
                    .ok()
                    .filter(|&n| n > 0)
                    .unwrap_or(1);
                return BigoFrame {
                    events: vec![DanmakuEvent {
                        id: 0,
                        kind: DanmakuKind::Gift,
                        sender: scalar(payload.get("from_uid")),
                        text: format!("{gname} ×{cnt}"),
                        color_rgb: 0xFFD700,
                        repeat_count: cnt,
                        timestamp_ms: now_ms(),
                    }],
                    ..BigoFrame::default()
                };
            }
            if !room_id.is_empty() && scalar(body.get("room_id")) != room_id {
                return BigoFrame::default();
            }
            let tag = scalar(payload.get("tag")).parse::<i64>().unwrap_or(0);
            if tag != 1 && tag != 2 {
                return BigoFrame::default();
            }
            let Some(raw_content) = payload.get("content").and_then(Value::as_str) else {
                return BigoFrame::default();
            };
            let Some(inner) = decode_b64_json(raw_content) else {
                return BigoFrame::default();
            };
            let msg = scalar(inner.get("m")).trim().to_string();
            if msg.is_empty() {
                return BigoFrame::default();
            }
            let sender = scalar(inner.get("n")).trim().to_string();
            BigoFrame {
                events: vec![DanmakuEvent {
                    id: 0,
                    kind: if tag == 2 {
                        DanmakuKind::Highlight
                    } else {
                        DanmakuKind::Chat
                    },
                    sender,
                    text: msg,
                    color_rgb: 0xFF_FFFF,
                    repeat_count: 1,
                    timestamp_ms: now_ms(),
                }],
                ..BigoFrame::default()
            }
        }
        _ => BigoFrame::default(),
    }
}

pub fn decode_events(packet: &[u8]) -> Vec<DanmakuEvent> {
    decode_frame(&String::from_utf8_lossy(packet), "").events
}

pub fn current_answer_frame(challenge: &str) -> String {
    answer_frame(challenge, now_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_bigo_challenge_and_b64_comment() {
        let ch = decode_frame("256\t{\"challenge\":\"abcdefgh12345678\"}", "55");
        assert_eq!(ch.challenge.as_deref(), Some("abcdefgh12345678"));
        let ans = answer_frame("abcdefgh12345678", 1_700_000_000);
        assert!(ans.starts_with("79108{"));

        let b64 = BASE64.encode(r#"{"n":"Luna","m":"Hello Bigo"}"#.as_bytes());
        let text_frame = format!(
            "2584\t{}",
            json!({
                "room_id": "55",
                "payload": { "tag": 1, "uid": "12", "content": b64 }
            })
        );
        let decoded = decode_frame(&text_frame, "55");
        assert_eq!(decoded.events.len(), 1);
        assert_eq!(decoded.events[0].sender, "Luna");
        assert_eq!(decoded.events[0].text, "Hello Bigo");
    }
}
