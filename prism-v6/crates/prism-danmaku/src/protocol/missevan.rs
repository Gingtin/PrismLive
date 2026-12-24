//! Missevan (猫耳 FM) WebSocket chat codec (flag=1 + 24-bit LE length + Brotli JSON).

use std::io::Read;

use brotli_decompressor::Decompressor;
use prism_core_types::{DanmakuEvent, DanmakuKind};
use serde_json::{json, Value};

pub const HEARTBEAT_FRAME: &str = "❤️";
const BROTLI_FLAG: u8 = 1;
const HEADER_LEN: usize = 4;
const MAX_DECOMPRESSED_BYTES: usize = 1024 * 1024;

pub fn encode_join(room_id: &str, uuid: &str) -> String {
    let rid = room_id.parse::<u64>().unwrap_or(0);
    json!({
        "action": "join",
        "uuid": uuid,
        "type": "room",
        "room_id": rid
    })
    .to_string()
}

pub fn decode_binary_frame(data: &[u8]) -> Result<Vec<DanmakuEvent>, String> {
    if data.len() <= HEADER_LEN || data[0] != BROTLI_FLAG {
        return Ok(Vec::new());
    }
    let declared_len = (data[1] as usize) | ((data[2] as usize) << 8) | ((data[3] as usize) << 16);
    if declared_len > MAX_DECOMPRESSED_BYTES {
        return Err(format!("missevan frame exceeds limit: {declared_len}"));
    }
    let mut decoder = Decompressor::new(&data[HEADER_LEN..], 4096);
    let mut out = Vec::with_capacity(declared_len.min(64 * 1024));
    (&mut decoder)
        .take((declared_len + 1) as u64)
        .read_to_end(&mut out)
        .map_err(|e| format!("missevan brotli decode failed: {e}"))?;
    if out.len() != declared_len {
        return Err(format!(
            "missevan length mismatch: got {}, expected {declared_len}",
            out.len()
        ));
    }
    let text = String::from_utf8_lossy(&out);
    Ok(decode_json_text(&text))
}

pub fn decode_json_text(text: &str) -> Vec<DanmakuEvent> {
    if text == HEARTBEAT_FRAME {
        return Vec::new();
    }
    let Ok(root) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let items: Vec<&Value> = match &root {
        Value::Array(arr) => arr.iter().collect(),
        Value::Object(_) => vec![&root],
        _ => return Vec::new(),
    };
    let mut events = Vec::new();
    for item in items {
        let ev_type = item.get("type").and_then(Value::as_str).unwrap_or("");
        let ev_name = item.get("event").and_then(Value::as_str).unwrap_or("");
        match (ev_type, ev_name) {
            ("message", "new" | "danmaku") => {
                let text = item
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if text.is_empty() {
                    continue;
                }
                let sender = item
                    .get("user")
                    .and_then(|u| u.get("username"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let ts = item
                    .get("timestamp")
                    .and_then(Value::as_i64)
                    .filter(|t| *t > 0)
                    .unwrap_or(0) as u64;
                events.push(DanmakuEvent {
                    id: ts,
                    kind: DanmakuKind::Chat,
                    sender,
                    text: text.to_string(),
                    color_rgb: 0xFFFFFF,
                    repeat_count: 1,
                    timestamp_ms: ts,
                });
            }
            ("question", "ask") => {
                let q = item.get("question");
                let text = q
                    .and_then(|v| v.get("question"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if text.is_empty() {
                    continue;
                }
                let price = q
                    .and_then(|v| v.get("price"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let sender = item
                    .get("user")
                    .and_then(|u| u.get("username"))
                    .or_else(|| q.and_then(|v| v.get("username")))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                events.push(DanmakuEvent {
                    id: 0,
                    kind: DanmakuKind::SuperChat,
                    sender,
                    text: format!("[{price} 钻] {text}"),
                    color_rgb: 0xFF99CC,
                    repeat_count: 1,
                    timestamp_ms: 0,
                });
            }
            ("gift", "send") => {
                let g = item.get("gift");
                let name = g
                    .and_then(|v| v.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("礼物");
                let count = g
                    .and_then(|v| v.get("num"))
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    .max(1);
                let sender = item
                    .get("user")
                    .and_then(|u| u.get("username"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                events.push(DanmakuEvent {
                    id: 0,
                    kind: DanmakuKind::Gift,
                    sender,
                    text: format!("{name} x{count}"),
                    color_rgb: 0xFFCC66,
                    repeat_count: count.min(u32::MAX as u64) as u32,
                    timestamp_ms: 0,
                });
            }
            _ => {}
        }
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_chat_question_and_gift_json_array() {
        let json = r#"[
            {"type":"message","event":"new","message":"晚上好","user":{"username":"听众"},"timestamp":1700},
            {"type":"question","event":"ask","question":{"question":"能唱一首吗","price":50},"user":{"username":"粉丝"}},
            {"type":"gift","event":"send","gift":{"name":"铃铛","num":3},"user":{"username":"大佬"}}
        ]"#;
        let evs = decode_json_text(json);
        assert_eq!(evs.len(), 3);
        assert_eq!(evs[0].text, "晚上好");
        assert_eq!(evs[1].kind, DanmakuKind::SuperChat);
        assert_eq!(evs[2].kind, DanmakuKind::Gift);
        assert_eq!(evs[2].repeat_count, 3);
    }

    #[test]
    fn rejects_oversized_header_without_allocating() {
        let fake = [BROTLI_FLAG, 0xFF, 0xFF, 0xFF, 0x00];
        assert!(decode_binary_frame(&fake).is_err());
    }
}
