//! SHOWROOM WebSocket comment broadcast codec (`SUB\t<key>`, `PING\tshowroom`, `MSG\t<key>\t<json>`).

use prism_core_types::{DanmakuEvent, DanmakuKind};
use serde_json::Value;

pub const PING_FRAME: &str = "PING\tshowroom";
pub const ACK_FRAME: &str = "ACK\tshowroom";

pub fn subscribe_frame(key: &str) -> String {
    format!("SUB\t{key}")
}

fn json_i64(v: Option<&Value>) -> Option<i64> {
    let val = v?;
    val.as_i64()
        .or_else(|| val.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| val.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn json_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub fn decode_frame(text: &str, key: &str) -> Vec<DanmakuEvent> {
    let Some(rest) = text.strip_prefix("MSG\t") else {
        return Vec::new();
    };
    let Some((msg_key, json_str)) = rest.split_once('\t') else {
        return Vec::new();
    };
    if !key.is_empty() && msg_key != key {
        return Vec::new();
    }
    let Ok(val) = serde_json::from_str::<Value>(json_str) else {
        return Vec::new();
    };
    let t = json_i64(val.get("t")).unwrap_or(0);
    let ts = json_i64(val.get("created_at"))
        .filter(|&s| s > 0)
        .map(|s| (s as u64).saturating_mul(1000))
        .unwrap_or_else(crate::protocol::wire::now_ms);
    let sender = json_text(val.get("ac"));
    match t {
        1 => {
            let cm = json_text(val.get("cm"));
            if cm.is_empty() {
                return Vec::new();
            }
            vec![DanmakuEvent {
                id: 0,
                kind: DanmakuKind::Chat,
                sender,
                text: cm,
                color_rgb: 0xFF_FFFF,
                repeat_count: 1,
                timestamp_ms: ts,
            }]
        }
        2 => {
            let g = json_text(val.get("g"));
            if g.is_empty() || g == "0" {
                return Vec::new();
            }
            let n = json_i64(val.get("n")).unwrap_or(1).max(1) as u32;
            vec![DanmakuEvent {
                id: 0,
                kind: DanmakuKind::Gift,
                sender,
                text: format!("Gift #{g} ×{n}"),
                color_rgb: 0xFFD700,
                repeat_count: n,
                timestamp_ms: ts,
            }]
        }
        _ => Vec::new(),
    }
}

pub fn decode_events(packet: &[u8]) -> Vec<DanmakuEvent> {
    decode_frame(&String::from_utf8_lossy(packet), "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_showroom_comment_and_gift() {
        let c =
            "MSG\tkey1\t{\"t\":1,\"cm\":\"こんばんは\",\"ac\":\"Ken\",\"created_at\":1700000000}";
        let evs = decode_frame(c, "key1");
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].sender, "Ken");
        assert_eq!(evs[0].text, "こんばんは");
        assert!(decode_frame(c, "other").is_empty());

        let g = "MSG\tkey1\t{\"t\":2,\"g\":1001,\"n\":5,\"ac\":\"Mei\"}";
        let gevs = decode_frame(g, "key1");
        assert_eq!(gevs[0].kind, DanmakuKind::Gift);
        assert_eq!(gevs[0].repeat_count, 5);
    }
}
