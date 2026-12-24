//! KilaKila guest chat room codec (Socket.IO 2 / Engine.IO 3 on `/live_chat_room_guest`).

use prism_core_types::{DanmakuEvent, DanmakuKind};
use serde_json::Value;

use crate::protocol::wire::now_ms;

pub const HOST: &str = "wim.hongrenshuo.com.cn";
pub const NAMESPACE: &str = "/live_chat_room_guest";
pub const PING_FRAME: &str = "2";

fn query(room_id: &str) -> String {
    format!("roomId={room_id}&appId=111&clientType=1")
}

pub fn endpoint_url(room_id: &str) -> String {
    format!(
        "wss://{HOST}/socket.io/?{}&EIO=3&transport=websocket",
        query(room_id)
    )
}

pub fn join_frame(room_id: &str) -> String {
    format!("40{NAMESPACE}?{},", query(room_id))
}

#[derive(Debug)]
pub enum KilakilaFrameAction {
    None,
    Joined,
    Dropped,
    Refused(String),
    Events(Vec<DanmakuEvent>),
}

fn json_i64(v: Option<&Value>) -> Option<i64> {
    let val = v?;
    val.as_i64()
        .or_else(|| val.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| val.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn json_obj(v: Option<&Value>) -> Option<Value> {
    match v? {
        Value::Object(_) => v.cloned(),
        Value::String(s) if !s.is_empty() => serde_json::from_str::<Value>(s)
            .ok()
            .filter(Value::is_object),
        _ => None,
    }
}

fn decode_uri_component_lossy(input: &str) -> Option<String> {
    if !input.contains('%') {
        return Some(input.to_string());
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn is_board_type(t: i64) -> bool {
    matches!(t, 240 | 300 | 301 | 532 | 534 | 706)
}

fn is_question_ui(t: i64) -> bool {
    matches!(t, 2 | 3 | 6 | 7 | 10 | 11 | 14 | 15)
}

fn parse_text_message(payload: &Value, room_id: &str) -> Option<DanmakuEvent> {
    let response = payload.get("body")?.get("response")?;
    if !room_id.is_empty() {
        if let Some(rid) = response.get("room_id") {
            let rid_str = match rid {
                Value::String(s) => s.trim().to_string(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            };
            if !rid_str.is_empty() && rid_str != room_id {
                return None;
            }
        }
    }
    let content = json_obj(response.get("content"))?;
    let msg_type = json_i64(content.get("t")).unwrap_or(0);
    let ts = response
        .get("created_at")
        .and_then(Value::as_u64)
        .filter(|&t| t > 0)
        .unwrap_or_else(now_ms);
    let sender = content
        .get("n")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    match msg_type {
        200 => {
            let text = content.get("c").and_then(Value::as_str)?.trim();
            if text.is_empty() {
                return None;
            }
            Some(DanmakuEvent {
                id: 0,
                kind: DanmakuKind::Chat,
                sender,
                text: text.to_string(),
                color_rgb: 0xFF_FFFF,
                repeat_count: 1,
                timestamp_ms: ts,
            })
        }
        220 | 10004 => {
            let item = content.get("c").and_then(Value::as_object)?;
            let name = item.get("name").and_then(Value::as_str)?.trim();
            if name.is_empty() {
                return None;
            }
            let count = json_i64(item.get("doubleCount")).unwrap_or(1).max(1) as u32;
            Some(DanmakuEvent {
                id: 0,
                kind: DanmakuKind::Gift,
                sender,
                text: format!("{name} ×{count}"),
                color_rgb: 0xFFD700,
                repeat_count: count,
                timestamp_ms: ts,
            })
        }
        t if is_board_type(t) => {
            let uc = content.get("uc")?.as_object()?;
            let ui_type = json_i64(uc.get("uiType"))?;
            if !is_question_ui(ui_type) {
                return None;
            }
            let q = uc.get("question")?.as_object()?;
            let price = json_i64(q.get("goldPrice"))?;
            if price <= 0 {
                return None;
            }
            let raw_text = q.get("content").and_then(Value::as_str)?;
            let text = decode_uri_component_lossy(raw_text)?.trim().to_string();
            if text.is_empty() {
                return None;
            }
            let asker = q
                .get("questionNickname")
                .and_then(Value::as_str)
                .and_then(decode_uri_component_lossy)
                .unwrap_or_default();
            Some(DanmakuEvent {
                id: 0,
                kind: DanmakuKind::SuperChat,
                sender: asker,
                text: format!("{text} ({price}红豆)"),
                color_rgb: 0xFF8C00,
                repeat_count: 1,
                timestamp_ms: ts,
            })
        }
        _ => None,
    }
}

fn error_text(body: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        if let Some(s) = val.as_str().filter(|s| !s.is_empty()) {
            return s.to_string();
        }
        if let Some(s) = val
            .get("message")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return s.to_string();
        }
    }
    if body.is_empty() {
        "error".to_string()
    } else {
        body.to_string()
    }
}

pub fn decode_frame(text: &str, room_id: &str) -> KilakilaFrameAction {
    if text.is_empty() || text.len() > 512 * 1024 {
        return KilakilaFrameAction::None;
    }
    let mut chars = text.chars();
    match chars.next() {
        Some('1') => KilakilaFrameAction::Dropped,
        Some('4') => {
            let packet = chars.as_str();
            let Some(pkt_type) = packet.chars().next() else {
                return KilakilaFrameAction::None;
            };
            let rest = &packet[pkt_type.len_utf8()..];
            let Some(after) = rest.strip_prefix(NAMESPACE) else {
                return KilakilaFrameAction::None;
            };
            let body = if after.is_empty() {
                ""
            } else if let Some(b) = after.strip_prefix(',') {
                b
            } else {
                return KilakilaFrameAction::None;
            };
            match pkt_type {
                '0' => KilakilaFrameAction::Joined,
                '1' => KilakilaFrameAction::Dropped,
                '4' => KilakilaFrameAction::Refused(error_text(body)),
                '2' => {
                    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(body) else {
                        return KilakilaFrameAction::None;
                    };
                    if arr.len() < 2 {
                        return KilakilaFrameAction::None;
                    }
                    let name = arr[0].as_str().unwrap_or("");
                    let Some(payload) = json_obj(Some(&arr[1])) else {
                        return KilakilaFrameAction::None;
                    };
                    match name {
                        "connect_error" => {
                            let code = json_i64(payload.get("code"));
                            if code == Some(0) {
                                KilakilaFrameAction::Joined
                            } else {
                                let msg = payload
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| format!("code {code:?}"));
                                KilakilaFrameAction::Refused(msg)
                            }
                        }
                        "text_message" => match parse_text_message(&payload, room_id) {
                            Some(ev) => KilakilaFrameAction::Events(vec![ev]),
                            None => KilakilaFrameAction::None,
                        },
                        _ => KilakilaFrameAction::None,
                    }
                }
                _ => KilakilaFrameAction::None,
            }
        }
        _ => KilakilaFrameAction::None,
    }
}

pub fn decode_events(packet: &[u8]) -> Vec<DanmakuEvent> {
    match decode_frame(&String::from_utf8_lossy(packet), "") {
        KilakilaFrameAction::Events(evs) => evs,
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_kilakila_join_chat_gift_and_question() {
        let j = decode_frame(
            r#"42/live_chat_room_guest,["connect_error","{\"code\":0}"]"#,
            "99",
        );
        assert!(matches!(j, KilakilaFrameAction::Joined));

        let chat_inner = r#"{"t":200,"n":"小鱼","c":"晚上好"}"#;
        let payload = serde_json::json!({
            "body": { "response": { "room_id": "99", "created_at": 1_700_000_000_000u64, "content": chat_inner } }
        })
        .to_string();
        let frame = format!(
            r#"42/live_chat_room_guest,{}"#,
            serde_json::json!(["text_message", payload])
        );
        match decode_frame(&frame, "99") {
            KilakilaFrameAction::Events(evs) => {
                assert_eq!(evs.len(), 1);
                assert_eq!(evs[0].sender, "小鱼");
                assert_eq!(evs[0].text, "晚上好");
            }
            _ => panic!("expected chat"),
        }

        let q_inner = serde_json::json!({
            "t": 240,
            "uc": {
                "uiType": 2,
                "question": {
                    "goldPrice": 1000,
                    "questionNickname": "%E5%B0%8F%E6%98%8E",
                    "content": "hello%20world"
                }
            }
        })
        .to_string();
        let q_payload = serde_json::json!({
            "body": { "response": { "room_id": "99", "content": q_inner } }
        })
        .to_string();
        let q_frame = format!(
            r#"42/live_chat_room_guest,{}"#,
            serde_json::json!(["text_message", q_payload])
        );
        match decode_frame(&q_frame, "99") {
            KilakilaFrameAction::Events(evs) => {
                assert_eq!(evs[0].kind, DanmakuKind::SuperChat);
                assert_eq!(evs[0].sender, "小明");
                assert!(evs[0].text.contains("hello world"));
            }
            _ => panic!("expected superchat"),
        }
    }
}
