//! FC2 Live control-socket chat codec (JSON text frames).
//!
//! Server pushes `{"name", "id", "arguments"}`. Chat arrives in `comment`
//! frames; join replays carry `history: 1` and are filtered out. Client sends
//! `{"name":"heartbeat","arguments":{},"id":N}` every 30s.

use prism_core_types::{DanmakuEvent, DanmakuKind};
use serde_json::Value;

pub const ANONYMOUS_NAME: &str = "[anonymous]";
pub const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fc2FrameAction {
    None,
    ConnectComplete,
    Events(Vec<DanmakuEvent>),
    Reconnect(String),
}

pub fn encode_heartbeat(id: u64) -> String {
    format!(r#"{{"name":"heartbeat","arguments":{{}},"id":{id}}}"#)
}

pub fn decode_frame(raw: &str) -> Fc2FrameAction {
    if raw.len() > MAX_FRAME_BYTES {
        return Fc2FrameAction::None;
    }
    let Ok(root) = serde_json::from_str::<Value>(raw) else {
        return Fc2FrameAction::None;
    };
    let Some(name) = root.get("name").and_then(Value::as_str) else {
        return Fc2FrameAction::None;
    };
    let args = root.get("arguments");

    match name {
        "connect_complete" => Fc2FrameAction::ConnectComplete,
        "comment" => {
            let mut events = Vec::new();
            if let Some(list) = args
                .and_then(|a| a.get("comments"))
                .and_then(Value::as_array)
            {
                for item in list {
                    if let Some(ev) = parse_comment(item) {
                        events.push(ev);
                    }
                }
            }
            if events.is_empty() {
                Fc2FrameAction::None
            } else {
                Fc2FrameAction::Events(events)
            }
        }
        "control_disconnection" => {
            let code = args
                .and_then(|a| a.get("code"))
                .and_then(Value::as_i64)
                .map(|c| format!(" {c}"))
                .unwrap_or_default();
            Fc2FrameAction::Reconnect(format!("control_disconnection{code}"))
        }
        "move_server" => Fc2FrameAction::Reconnect("move_server".to_string()),
        _ => Fc2FrameAction::None,
    }
}

pub fn decode_events(bytes: &[u8]) -> Vec<DanmakuEvent> {
    let text = String::from_utf8_lossy(bytes);
    match decode_frame(&text) {
        Fc2FrameAction::Events(evs) => evs,
        _ => Vec::new(),
    }
}

fn is_truthy_one(val: Option<&Value>) -> bool {
    match val {
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "1",
        _ => false,
    }
}

fn parse_comment(item: &Value) -> Option<DanmakuEvent> {
    let obj = item.as_object()?;
    if is_truthy_one(obj.get("history")) {
        return None;
    }
    let raw_msg = obj.get("comment").and_then(Value::as_str)?;
    let text = plain_text(raw_msg);
    if text.is_empty() {
        return None;
    }
    let raw_name = obj.get("user_name").and_then(Value::as_str).unwrap_or("");
    let cleaned_name = plain_text(raw_name);
    let sender = if is_truthy_one(obj.get("anonymous")) || cleaned_name.is_empty() {
        ANONYMOUS_NAME.to_string()
    } else {
        cleaned_name
    };
    let ts_ms = obj
        .get("timestamp")
        .and_then(Value::as_i64)
        .filter(|t| *t > 0)
        .unwrap_or(0) as u64;
    let color_rgb = obj
        .get("color")
        .and_then(Value::as_str)
        .map(map_color)
        .unwrap_or(0xFFFFFF);

    Some(DanmakuEvent {
        id: ts_ms,
        kind: DanmakuKind::Chat,
        sender,
        text,
        color_rgb,
        repeat_count: 1,
        timestamp_ms: ts_ms,
    })
}

fn map_color(name: &str) -> u32 {
    match name.trim().to_ascii_lowercase().as_str() {
        "red" => 0xE63D37,
        "pink" => 0xE13396,
        "orange" => 0xDC7611,
        "yellow" => 0xE1AC00,
        "green" => 0x33BD4A,
        "cyan" => 0x1B94C7,
        "blue" => 0x4472F3,
        "purple" => 0xB84AC5,
        _ => 0xFFFFFF,
    }
}

fn plain_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    let bytes = input.as_bytes();
    let mut i = 0;
    for ch in input.chars() {
        if !in_tag && ch == '<' {
            if let Some(next) = bytes.get(i + 1).copied() {
                if next == b'/' || next == b'!' || next == b'?' || next.is_ascii_alphabetic() {
                    in_tag = true;
                    i += ch.len_utf8();
                    continue;
                }
            }
        } else if in_tag && ch == '>' {
            in_tag = false;
            i += ch.len_utf8();
            continue;
        }
        if !in_tag {
            out.push(ch);
        }
        i += ch.len_utf8();
    }
    decode_basic_entities(&out).trim().to_string()
}

fn decode_basic_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_live_comment_skips_history_and_strips_tags() {
        let frame = r#"{
            "name": "comment",
            "arguments": {
                "comments": [
                    {"comment": "old replay", "user_name": "a", "history": 1},
                    {"comment": "<b>Hello &amp; welcome</b>", "user_name": "Alice", "color": "cyan", "timestamp": 1700000000123},
                    {"comment": "secret sender", "user_name": "Bob", "anonymous": 1, "timestamp": 1700000000456}
                ]
            }
        }"#;
        let Fc2FrameAction::Events(events) = decode_frame(frame) else {
            panic!("expected Events");
        };
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].sender, "Alice");
        assert_eq!(events[0].text, "Hello & welcome");
        assert_eq!(events[0].color_rgb, 0x1B94C7);
        assert_eq!(events[1].sender, ANONYMOUS_NAME);
        assert_eq!(events[1].text, "secret sender");
    }

    #[test]
    fn handles_control_signals_and_malformed_json() {
        assert_eq!(
            decode_frame(r#"{"name":"connect_complete","arguments":{}}"#),
            Fc2FrameAction::ConnectComplete
        );
        assert!(matches!(
            decode_frame(r#"{"name":"control_disconnection","arguments":{"code":4500}}"#),
            Fc2FrameAction::Reconnect(msg) if msg.contains("4500")
        ));
        assert_eq!(decode_frame("{broken"), Fc2FrameAction::None);
        assert_eq!(
            encode_heartbeat(3),
            r#"{"name":"heartbeat","arguments":{},"id":3}"#
        );
    }
}
