//! LOOK Live (NetEase Yunxin) socket.io 0.9 WebSocket danmaku codec.

use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};
use serde_json::{json, Map, Value};

use crate::protocol::wire::{now_ms, random_bytes, to_hex};

pub const APP_KEY: &str = "3a6a3e48f6854dfa4e4464f3bdaec3b4";
pub const SDK_VERSION: &str = "47";
pub const PROTOCOL_VERSION: i64 = 1;
pub const OS: &str = "Windows 10 64-bit";
pub const BROWSER: &str = "Chrome 140.0.0.0";
pub const GUEST_NICK: &str = "匿名用户";
pub const SOCKET_HEARTBEAT: &str = "2::";
pub const LINK_HEARTBEAT: &str = r#"3:::{"SID":1,"CID":2,"SER":0}"#;

#[derive(Debug, Clone)]
pub struct LookGuest {
    pub account: String,
    pub device_id: String,
    pub session: String,
}

impl LookGuest {
    pub fn random() -> Self {
        let g1 = to_hex(&random_bytes::<16>(b"look-acct"));
        let g2 = to_hex(&random_bytes::<16>(b"look-dev"));
        let g3 = to_hex(&random_bytes::<16>(b"look-sess"));
        Self {
            account: format!("nimanon_{g1}"),
            device_id: g2,
            session: g3,
        }
    }
}

#[derive(Debug, Default)]
pub struct LookFrame {
    pub events: Vec<DanmakuEvent>,
    pub replies: Vec<String>,
    pub opened: bool,
    pub joined: bool,
    pub refusal: Option<i64>,
    pub kicked: Option<i64>,
    pub dropped: bool,
}

pub fn parse_handshake_sid(body: &str) -> PrismResult<String> {
    let trimmed = body.trim();
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() < 4 {
        return Err(PrismError::Parse {
            platform: "looklive".to_string(),
            message: "socket.io handshake too few fields".to_string(),
        });
    }
    let sid = parts[0];
    if sid.is_empty()
        || sid.len() > 128
        || !sid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(PrismError::Parse {
            platform: "looklive".to_string(),
            message: "socket.io handshake invalid sid".to_string(),
        });
    }
    if !parts[3].split(',').any(|t| t == "websocket") {
        return Err(PrismError::Parse {
            platform: "looklive".to_string(),
            message: "socket.io handshake lacks websocket transport".to_string(),
        });
    }
    Ok(sid.to_string())
}

pub fn login_frame(chatroom_id: &str, guest: &LookGuest, serial: u64, again: bool) -> String {
    let room_num = chatroom_id.trim().parse::<i64>().unwrap_or(0);
    let chatroom = json!({
        "1": APP_KEY,
        "2": guest.account,
        "3": guest.device_id,
        "5": room_num,
        "8": if again { 1 } else { 0 },
        "20": GUEST_NICK,
        "21": " ",
        "26": guest.session,
        "38": 1
    });
    let im = json!({
        "4": OS,
        "6": SDK_VERSION,
        "8": if again { 0 } else { 1 },
        "9": PROTOCOL_VERSION,
        "13": guest.device_id,
        "18": APP_KEY,
        "19": guest.account,
        "24": BROWSER,
        "26": guest.session,
        "1000": ""
    });
    let cmd = json!({
        "SID": 13,
        "CID": 2,
        "SER": serial,
        "Q": [
            { "t": "byte", "v": 1 },
            { "t": "Property", "v": chatroom },
            { "t": "Property", "v": im }
        ]
    });
    format!("3:::{cmd}")
}

fn split_payload(text: &str) -> Vec<String> {
    if !text.starts_with('\u{fffd}') {
        return vec![text.to_string()];
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut out = Vec::new();
    let mut idx = 1usize;
    while idx < units.len() {
        let Some(rel_end) = units[idx..].iter().position(|&u| u == 0xfffd) else {
            break;
        };
        let end = idx + rel_end;
        let len_str = String::from_utf16_lossy(&units[idx..end]);
        let Ok(len) = len_str.parse::<usize>() else {
            break;
        };
        let start = end + 1;
        let Some(finish) = start.checked_add(len).filter(|&f| f <= units.len()) else {
            break;
        };
        out.push(String::from_utf16_lossy(&units[start..finish]));
        idx = finish.saturating_add(1);
    }
    out
}

fn parse_socketio_packet(packet: &str) -> Option<(&str, Option<&str>, bool, &str)> {
    let (pkt_type, rest) = packet.split_once(':')?;
    if pkt_type.is_empty() {
        return None;
    }
    let (id_raw, rest2) = rest.split_once(':')?;
    let (id_opt, has_plus) = if let Some(stripped) = id_raw.strip_suffix('+') {
        (Some(stripped).filter(|s| !s.is_empty()), true)
    } else {
        (Some(id_raw).filter(|s| !s.is_empty()), false)
    };
    let (endpoint, data) = match rest2.split_once(':') {
        Some((ep, d)) => (ep, d),
        None => (rest2, ""),
    };
    if !endpoint.is_empty() {
        return None;
    }
    Some((pkt_type, id_opt, has_plus, data))
}

fn json_i64(v: Option<&Value>) -> Option<i64> {
    let val = v?;
    val.as_i64()
        .or_else(|| val.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| val.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn scalar_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn expand_user(val: Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                let nk = match k.as_str() {
                    "n" => "nickname",
                    "i" => "userId",
                    "l" => "liveLevel",
                    "fcl" => "fanClubLevel",
                    "fcn" => "fanClubName",
                    other => other,
                };
                out.insert(nk.to_string(), v);
            }
            Value::Object(out)
        }
        other => other,
    }
}

fn expand_content(val: Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if k == "u" {
                    out.insert("user".to_string(), expand_user(v));
                } else {
                    out.insert(k, v);
                }
            }
            Value::Object(out)
        }
        other => other,
    }
}

fn decode_custom(v: Option<&Value>) -> Option<Value> {
    let raw = v?.as_str()?;
    if raw.is_empty() {
        return None;
    }
    let parsed = serde_json::from_str::<Value>(raw).ok()?;
    let Value::Object(map) = parsed else {
        return None;
    };
    if json_i64(map.get("sp")) != Some(1) {
        return Some(Value::Object(map));
    }
    let mut out = Map::new();
    for (k, val) in map {
        if k == "c" {
            out.insert("content".to_string(), expand_content(val));
        } else {
            out.insert(k, val);
        }
    }
    Some(Value::Object(out))
}

fn is_held(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
        _ => true,
    }
}

fn parse_chat_or_gift(msg: &Value) -> Vec<DanmakuEvent> {
    let Some(obj) = msg.as_object() else {
        return Vec::new();
    };
    let msg_type = json_i64(obj.get("2")).unwrap_or(-1);
    let Some(custom) = decode_custom(obj.get("4")) else {
        return Vec::new();
    };
    let ts = json_i64(obj.get("20"))
        .filter(|&t| t > 0)
        .map(|t| t as u64)
        .unwrap_or_else(now_ms);
    let mut out = Vec::new();

    let sender_name = |content: &Map<String, Value>| -> String {
        let user = content.get("user").and_then(Value::as_object);
        user.map(|u| {
            let n = scalar_text(u.get("nickname"));
            if n.is_empty() {
                scalar_text(u.get("nickName"))
            } else {
                n
            }
        })
        .unwrap_or_default()
    };

    match msg_type {
        0 => {
            if custom.get("bizName").and_then(Value::as_str) != Some("iplay") {
                return out;
            }
            let text = scalar_text(obj.get("3"));
            if text.is_empty() {
                return out;
            }
            let Some(content) = custom.get("content").and_then(Value::as_object) else {
                return out;
            };
            if content
                .get("commonCtrl")
                .and_then(Value::as_object)
                .is_some_and(|ctrl| is_held(ctrl.get("riskLevelKey")))
            {
                return out;
            }
            if content.get("user").and_then(Value::as_object).is_none() {
                return out;
            }
            out.push(DanmakuEvent {
                id: 0,
                kind: DanmakuKind::Chat,
                sender: sender_name(content),
                text,
                color_rgb: 0xFF_FFFF,
                repeat_count: 1,
                timestamp_ms: ts,
            });
        }
        100 => {
            if scalar_text(obj.get("21")) == "musiclive_server"
                && json_i64(custom.get("type")) == Some(2601)
            {
                if let Some(content) = custom.get("content").and_then(Value::as_object) {
                    if let Some(emoji) = decode_custom(content.get("emoji")) {
                        let name = scalar_text(emoji.get("name"));
                        if !name.is_empty() {
                            out.push(DanmakuEvent {
                                id: 0,
                                kind: DanmakuKind::Chat,
                                sender: sender_name(content),
                                text: format!("[{name}]"),
                                color_rgb: 0xFF_FFFF,
                                repeat_count: 1,
                                timestamp_ms: ts,
                            });
                        }
                    }
                }
            } else if json_i64(custom.get("type")) == Some(102) {
                if let Some(content) = custom.get("content").and_then(Value::as_object) {
                    if json_i64(content.get("giftId")).is_some_and(|id| id > 0) {
                        let gname = scalar_text(content.get("giftName"));
                        let count = json_i64(content.get("number")).unwrap_or(1).max(1) as u32;
                        out.push(DanmakuEvent {
                            id: 0,
                            kind: DanmakuKind::Gift,
                            sender: sender_name(content),
                            text: format!("{gname} ×{count}"),
                            color_rgb: 0xFFD700,
                            repeat_count: count,
                            timestamp_ms: ts,
                        });
                    }
                }
            }
        }
        _ => {}
    }
    out
}

fn unwrap_answer(data: &str) -> Option<(i64, i64, Option<i64>, Vec<Value>)> {
    let val = serde_json::from_str::<Value>(data).ok()?;
    let sid = json_i64(val.get("sid"))?;
    let cid = json_i64(val.get("cid"))?;
    let code = json_i64(val.get("code"));
    let r = val.get("r").and_then(Value::as_array);
    if sid == 4 && (cid == 10 || cid == 11) {
        let wrapped = r?.get(1)?.as_object()?;
        let header = wrapped.get("headerPacket")?.as_object()?;
        let body = wrapped.get("body")?.as_array()?.clone();
        let inner_sid = json_i64(header.get("sid"))?;
        let inner_cid = json_i64(header.get("cid"))?;
        return Some((inner_sid, inner_cid, code, body));
    }
    Some((sid, cid, code, r.cloned().unwrap_or_default()))
}

pub fn decode_frame(text: &str) -> LookFrame {
    let mut out = LookFrame::default();
    for pkt in split_payload(text) {
        let Some((pkt_type, id_opt, has_plus, data)) = parse_socketio_packet(&pkt) else {
            continue;
        };
        match pkt_type {
            "0" | "7" => out.dropped = true,
            "1" => out.opened = true,
            "2" => out.replies.push(SOCKET_HEARTBEAT.to_string()),
            "3" => {
                if let Some(id) = id_opt {
                    if !has_plus {
                        out.replies.push(format!("6:::{id}"));
                    }
                }
                let Some((sid, cid, code, body)) = unwrap_answer(data) else {
                    continue;
                };
                match (sid, cid) {
                    (13, 2) => {
                        if code == Some(200) {
                            out.joined = true;
                        } else if out.refusal.is_none() {
                            out.refusal = Some(code.unwrap_or(0));
                        }
                    }
                    (13, 3) if code == Some(200) => {
                        if out.kicked.is_none() {
                            out.kicked = Some(json_i64(body.first()).unwrap_or(0));
                        }
                    }
                    (13, 7) if code == Some(200) => {
                        if let Some(first) = body.first() {
                            out.events.extend(parse_chat_or_gift(first));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    out
}

pub fn decode_events(packet: &[u8]) -> Vec<DanmakuEvent> {
    decode_frame(&String::from_utf8_lossy(packet)).events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_looklive_handshake_short_key_chat_and_wrapper() {
        let sid = parse_handshake_sid("abc-123:60:60:websocket,xhr-polling").unwrap();
        assert_eq!(sid, "abc-123");

        let custom = json!({
            "sp": 1,
            "bizName": "iplay",
            "c": { "u": { "n": "乐迷", "i": "42" } }
        })
        .to_string();
        let inner = json!({
            "sid": 4,
            "cid": 10,
            "code": 200,
            "r": [0, {
                "headerPacket": { "sid": 13, "cid": 7 },
                "body": [{ "2": 0, "3": "唱得真好听", "4": custom, "20": 1_700_000_000_000i64 }]
            }]
        });
        let raw = format!("3:7::{}", inner);
        let frame = decode_frame(&raw);
        assert_eq!(frame.replies, vec!["6:::7"]);
        assert_eq!(frame.events.len(), 1);
        assert_eq!(frame.events[0].sender, "乐迷");
        assert_eq!(frame.events[0].text, "唱得真好听");
    }
}
