//! Xiaohongshu RWP WebSocket framing and decoder (`wss://apppush-rws.xiaohongshu.com/rwp`).
//! Note: live sessions require a guest visitor identity (`sid`/`uid`/`deviceId`/`fingerprint`).

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use prism_core_types::{DanmakuEvent, DanmakuKind};
use serde_json::{json, Value};

pub const ENDPOINT: &str = "wss://apppush-rws.xiaohongshu.com/rwp";
pub const HEARTBEAT_FRAME: &str = r#"{"v":1,"t":0}"#;

pub fn control_frame(id: &str, op: u32, body: Value) -> String {
    json!({
        "v": 1,
        "t": 2,
        "m": id,
        "b": { "d": { "a": 1, "s": op, "b": body } }
    })
    .to_string()
}

pub fn register_frame(id: &str) -> String {
    control_frame(
        id,
        1,
        json!({
            "bizInfo": { "bizName": "room", "serializeType": "json" },
            "register": true
        }),
    )
}

pub fn join_frame(id: &str, room_id: &str) -> String {
    control_frame(
        id,
        8,
        json!({
            "info": { "bizName": "room", "roomId": room_id, "roomType": "LIVE" }
        }),
    )
}

pub fn decode_frame(text: &str, room_id: &str) -> Vec<DanmakuEvent> {
    if text.len() > 1024 * 1024 {
        return Vec::new();
    }
    let Ok(frame) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    if frame.get("t").and_then(Value::as_i64) != Some(4) {
        return Vec::new();
    }
    let Some(data) = frame.get("b").and_then(|b| b.get("d")) else {
        return Vec::new();
    };
    if data.get("biz").and_then(Value::as_str) != Some("room") {
        return Vec::new();
    }
    let Some(batch) = data.get("b").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in batch.iter().take(256) {
        let Some(enc) = item.get("d").and_then(Value::as_str) else {
            continue;
        };
        let Ok(raw) = BASE64.decode(enc.trim()) else {
            continue;
        };
        let Ok(payload) = serde_json::from_slice::<Value>(&raw) else {
            continue;
        };
        if payload.get("roomType").and_then(Value::as_str) != Some("LIVE") {
            continue;
        }
        if !room_id.is_empty()
            && payload
                .get("roomId")
                .and_then(Value::as_str)
                .is_some_and(|r| r != room_id)
        {
            continue;
        }
        let custom = match payload.get("customData") {
            Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
            Some(v) => Some(v.clone()),
            None => None,
        };
        let Some(custom) = custom else {
            continue;
        };
        if custom.get("type").and_then(Value::as_str) != Some("text") {
            continue;
        }
        let desc = custom
            .get("desc")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if desc.is_empty() {
            continue;
        }
        let nick = custom
            .get("profile")
            .and_then(|p| p.get("nickname"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let ts = payload
            .get("ts")
            .and_then(Value::as_u64)
            .filter(|&t| t > 0)
            .unwrap_or_else(crate::protocol::wire::now_ms);
        out.push(DanmakuEvent {
            id: 0,
            kind: DanmakuKind::Chat,
            sender: nick,
            text: desc.to_string(),
            color_rgb: 0xFF_FFFF,
            repeat_count: 1,
            timestamp_ms: ts,
        });
    }
    out
}

pub fn decode_events(packet: &[u8]) -> Vec<DanmakuEvent> {
    decode_frame(&String::from_utf8_lossy(packet), "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_xhs_rwp_base64_chat() {
        let inner = json!({
            "roomId": "1001",
            "roomType": "LIVE",
            "ts": 1700000000000u64,
            "customData": json!({
                "type": "text",
                "desc": "好好看",
                "profile": { "nickname": "小红" }
            }).to_string()
        });
        let b64 = BASE64.encode(inner.to_string().as_bytes());
        let frame = json!({
            "t": 4,
            "b": { "d": { "biz": "room", "b": [{ "d": b64 }] } }
        })
        .to_string();
        let evs = decode_frame(&frame, "1001");
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].sender, "小红");
        assert_eq!(evs[0].text, "好好看");
    }
}
