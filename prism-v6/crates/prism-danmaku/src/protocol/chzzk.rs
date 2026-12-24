//! CHZZK chat protocol codec (NAVER chat SDK JSON text frames).

use prism_core_types::{DanmakuEvent, DanmakuKind};
use serde_json::{json, Value};

pub const PING_FRAME: &str = r#"{"ver":"3","cmd":0}"#;
pub const PONG_FRAME: &str = r#"{"ver":"3","cmd":10000}"#;
pub const RECENT_COUNT: u32 = 50;

pub const DEFAULT_CHAT_SERVERS: &[&str] = &[
    "kr-ss1.chat.naver.com",
    "kr-ss2.chat.naver.com",
    "kr-ss3.chat.naver.com",
    "kr-ss4.chat.naver.com",
    "kr-ss5.chat.naver.com",
];

const TEXT_TYPE: i64 = 1;
const DONATION_TYPE: i64 = 10;
const SUBSCRIPTION_TYPE: i64 = 11;
const SUBSCRIPTION_GIFT_TYPE: i64 = 12;
const SYSTEM_TYPE: i64 = 30;
const ANONYMOUS_DONOR: &str = "익명의 후원자";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChzzkFrameAction {
    None,
    Ping,
    Joined {
        session_id: String,
    },
    Refused {
        code: i64,
        message: String,
        retry: bool,
    },
    Closed,
    Events(Vec<DanmakuEvent>),
}

pub fn encode_join(chat_channel_id: &str, access_token: &str) -> String {
    json!({
        "ver": "3",
        "cmd": 100,
        "svcid": "game",
        "cid": chat_channel_id,
        "bdy": {
            "uid": Value::Null,
            "devType": 2001,
            "accTkn": access_token,
            "auth": "READ"
        },
        "tid": 1
    })
    .to_string()
}

pub fn encode_recent(chat_channel_id: &str, session_id: &str) -> String {
    json!({
        "ver": "3",
        "cmd": 5101,
        "svcid": "game",
        "cid": chat_channel_id,
        "sid": session_id,
        "bdy": {
            "recentMessageCount": RECENT_COUNT
        },
        "tid": 2
    })
    .to_string()
}

pub fn decode_frame(raw: &str) -> ChzzkFrameAction {
    let Ok(root) = serde_json::from_str::<Value>(raw) else {
        return ChzzkFrameAction::None;
    };
    let Some(cmd) = root.get("cmd").and_then(Value::as_i64) else {
        return ChzzkFrameAction::None;
    };
    let body = root.get("bdy");
    match cmd {
        0 => ChzzkFrameAction::Ping,
        90102 => ChzzkFrameAction::Closed,
        10100 => {
            let code = root.get("retCode").and_then(Value::as_i64).unwrap_or(-1);
            if code == 0 {
                let session_id = body
                    .and_then(|b| b.get("sid"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                ChzzkFrameAction::Joined { session_id }
            } else {
                let message = root
                    .get("retMsg")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let retry = matches!(code, 302..=304);
                ChzzkFrameAction::Refused {
                    code,
                    message,
                    retry,
                }
            }
        }
        93101 | 93102 => {
            let mut events = Vec::new();
            if let Some(arr) = body.and_then(Value::as_array) {
                for item in arr {
                    events.extend(parse_line(item, false));
                }
            }
            ChzzkFrameAction::Events(events)
        }
        15101 => {
            if root.get("retCode").and_then(Value::as_i64) != Some(0) {
                return ChzzkFrameAction::None;
            }
            let mut events = Vec::new();
            if let Some(arr) = body
                .and_then(|b| b.get("messageList"))
                .and_then(Value::as_array)
            {
                for item in arr {
                    events.extend(parse_line(item, true));
                }
            }
            if let Some(notice) = body.and_then(|b| parse_embedded_object(b.get("notice"))) {
                if let Some(ev) = parse_pinned(&notice) {
                    events.push(ev);
                }
            }
            ChzzkFrameAction::Events(events)
        }
        94010 => {
            if let Some(notice) = body.and_then(Value::as_object) {
                if let Some(ev) = parse_pinned(notice) {
                    return ChzzkFrameAction::Events(vec![ev]);
                }
            }
            ChzzkFrameAction::None
        }
        _ => ChzzkFrameAction::None,
    }
}

pub fn decode_events(bytes: &[u8]) -> Vec<DanmakuEvent> {
    let text = String::from_utf8_lossy(bytes);
    match decode_frame(&text) {
        ChzzkFrameAction::Events(evs) => evs,
        _ => Vec::new(),
    }
}

fn parse_line(item: &Value, recent: bool) -> Vec<DanmakuEvent> {
    let Some(obj) = item.as_object() else {
        return Vec::new();
    };
    let status_key = if recent {
        "messageStatusType"
    } else {
        "msgStatusType"
    };
    if let Some(st) = obj.get(status_key).and_then(Value::as_str) {
        if st != "NORMAL" {
            return Vec::new();
        }
    }
    let type_key = if recent {
        "messageTypeCode"
    } else {
        "msgTypeCode"
    };
    let msg_type = parse_i64(obj.get(type_key)).unwrap_or(TEXT_TYPE);
    let time_key = if recent { "messageTime" } else { "msgTime" };
    let ts_ms = parse_i64(obj.get(time_key)).filter(|t| *t > 0).unwrap_or(0) as u64;
    let text_key = if recent { "content" } else { "msg" };
    let text = scalar_string(obj.get(text_key)).trim().to_string();
    let user_key = if recent { "userId" } else { "uid" };
    let uid = scalar_string(obj.get(user_key));
    let profile = parse_embedded_object(obj.get("profile"));
    let extras = parse_embedded_object(obj.get("extras"));
    let nickname = profile
        .as_ref()
        .and_then(|p| p.get("nickname"))
        .and_then(Value::as_str)
        .or_else(|| {
            extras
                .as_ref()
                .and_then(|e| e.get("nickname"))
                .and_then(Value::as_str)
        })
        .unwrap_or("")
        .trim()
        .to_string();

    let mut out = Vec::new();
    match msg_type {
        TEXT_TYPE => {
            if !text.is_empty() {
                out.push(DanmakuEvent {
                    id: ts_ms,
                    kind: DanmakuKind::Chat,
                    sender: nickname,
                    text,
                    color_rgb: 0xFFFFFF,
                    repeat_count: 1,
                    timestamp_ms: ts_ms,
                });
            }
        }
        SUBSCRIPTION_TYPE => {
            let tier = extras
                .as_ref()
                .and_then(|e| e.get("tierName"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let months = extras
                .as_ref()
                .and_then(|e| parse_i64(e.get("month")))
                .unwrap_or(0);
            let sub_text = match (tier.is_empty(), months > 0) {
                (true, true) => format!("{nickname} subscribed ({months} mo)"),
                (true, false) => format!("{nickname} subscribed"),
                (false, true) => format!("{nickname} subscribed to {tier} ({months} mo)"),
                (false, false) => format!("{nickname} subscribed to {tier}"),
            };
            out.push(DanmakuEvent {
                id: ts_ms,
                kind: DanmakuKind::System,
                sender: nickname.clone(),
                text: sub_text,
                color_rgb: 0xFFFFFF,
                repeat_count: 1,
                timestamp_ms: ts_ms,
            });
            if !text.is_empty() {
                out.push(DanmakuEvent {
                    id: ts_ms,
                    kind: DanmakuKind::Chat,
                    sender: nickname,
                    text,
                    color_rgb: 0xFFFFFF,
                    repeat_count: 1,
                    timestamp_ms: ts_ms,
                });
            }
        }
        DONATION_TYPE => {
            let is_anon = extras
                .as_ref()
                .and_then(|e| e.get("isAnonymous"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || uid == "anonymous";
            let amount = extras
                .as_ref()
                .and_then(|e| parse_i64(e.get("payAmount")))
                .unwrap_or(0)
                .max(0);
            if text.is_empty() && amount == 0 {
                return out;
            }
            let sender = if is_anon {
                ANONYMOUS_DONOR.to_string()
            } else {
                nickname
            };
            let display = if amount > 0 && !text.is_empty() {
                format!("[{amount} 치즈] {text}")
            } else if amount > 0 {
                format!("[{amount} 치즈]")
            } else {
                text
            };
            out.push(DanmakuEvent {
                id: ts_ms,
                kind: DanmakuKind::SuperChat,
                sender,
                text: display,
                color_rgb: 0x00FFA3,
                repeat_count: 1,
                timestamp_ms: ts_ms,
            });
        }
        SUBSCRIPTION_GIFT_TYPE => {
            let is_anon = uid == "anonymous";
            let giver = if is_anon {
                ANONYMOUS_DONOR.to_string()
            } else {
                nickname
            };
            let qty = extras
                .as_ref()
                .and_then(|e| parse_i64(e.get("quantity")))
                .unwrap_or(1)
                .max(1);
            out.push(DanmakuEvent {
                id: ts_ms,
                kind: DanmakuKind::Gift,
                sender: giver.clone(),
                text: format!("{giver} gifted {qty} sub(s)"),
                color_rgb: 0x00FFA3,
                repeat_count: qty as u32,
                timestamp_ms: ts_ms,
            });
        }
        SYSTEM_TYPE => {
            if extras
                .as_ref()
                .and_then(|e| e.get("visibleRoles"))
                .and_then(Value::as_array)
                .is_some_and(|r| !r.is_empty())
            {
                return out;
            }
            let desc = extras
                .as_ref()
                .and_then(|e| e.get("description"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let combined = match (text.is_empty(), desc.is_empty()) {
                (false, false) => format!("{text}: {desc}"),
                (false, true) => text,
                (true, false) => desc.to_string(),
                (true, true) => return out,
            };
            out.push(DanmakuEvent {
                id: ts_ms,
                kind: DanmakuKind::System,
                sender: String::new(),
                text: combined,
                color_rgb: 0xFFFFFF,
                repeat_count: 1,
                timestamp_ms: ts_ms,
            });
        }
        _ => {}
    }
    out
}

fn parse_pinned(notice: &serde_json::Map<String, Value>) -> Option<DanmakuEvent> {
    let time = parse_i64(notice.get("messageTime")).filter(|t| *t > 0)?;
    let text = scalar_string(notice.get("content")).trim().to_string();
    if text.is_empty() {
        return None;
    }
    let author = parse_embedded_object(notice.get("profile"))
        .and_then(|p| {
            p.get("nickname")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        })
        .unwrap_or_default();
    Some(DanmakuEvent {
        id: time as u64,
        kind: DanmakuKind::System,
        sender: author,
        text: format!("[PIN] {text}"),
        color_rgb: 0xFFFFFF,
        repeat_count: 1,
        timestamp_ms: 0,
    })
}

fn parse_embedded_object(val: Option<&Value>) -> Option<serde_json::Map<String, Value>> {
    match val {
        Some(Value::Object(map)) => Some(map.clone()),
        Some(Value::String(s)) if !s.is_empty() => serde_json::from_str::<Value>(s)
            .ok()
            .and_then(|v| v.as_object().cloned()),
        _ => None,
    }
}

fn parse_i64(val: Option<&Value>) -> Option<i64> {
    match val {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn scalar_string(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_chat_donation_and_skips_blinded() {
        let frame = r#"{
            "ver": "3",
            "cmd": 93101,
            "bdy": [
                {"msg": "안녕하세요", "uid": "u1", "msgTime": 1700000001000, "msgTypeCode": 1, "msgStatusType": "NORMAL", "profile": "{\"nickname\":\"시청자1\"}"},
                {"msg": "hidden", "uid": "u2", "msgTime": 1700000002000, "msgTypeCode": 1, "msgStatusType": "CBOTBLIND", "profile": "{\"nickname\":\"bad\"}"},
                {"msg": "응원해요", "uid": "u3", "msgTime": 1700000003000, "msgTypeCode": 10, "msgStatusType": "NORMAL", "profile": "{\"nickname\":\"후원자\"}", "extras": "{\"payAmount\":5000,\"isAnonymous\":false}"}
            ]
        }"#;
        let ChzzkFrameAction::Events(events) = decode_frame(frame) else {
            panic!("expected Events");
        };
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].sender, "시청자1");
        assert_eq!(events[0].text, "안녕하세요");
        assert_eq!(events[1].kind, DanmakuKind::SuperChat);
        assert!(events[1].text.contains("5000 치즈"));
    }

    #[test]
    fn handles_ping_join_and_closed_signals() {
        assert_eq!(decode_frame(r#"{"cmd":0}"#), ChzzkFrameAction::Ping);
        assert_eq!(
            decode_frame(r#"{"cmd":10100,"retCode":0,"bdy":{"sid":"s123"}}"#),
            ChzzkFrameAction::Joined {
                session_id: "s123".to_string()
            }
        );
        assert_eq!(decode_frame(r#"{"cmd":90102}"#), ChzzkFrameAction::Closed);
        assert_eq!(decode_frame("bad json"), ChzzkFrameAction::None);
    }
}
