//! Picarto chat codec (JSON text frames over `wss://chat.picarto.tv/chat/token=...`).

use prism_core_types::{DanmakuEvent, DanmakuKind};
use serde_json::Value;

pub const HEARTBEAT_FRAME: &str = r#"{"type":"ping","message":"__ping__"}"#;
pub const REFUSED_CODE: &str = "JWT_TOKEN";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PicartoFrameAction {
    Events(Vec<DanmakuEvent>),
    TokenRefused,
}

pub fn decode_frame(raw: &str, channel_name: &str) -> PicartoFrameAction {
    let Ok(root) = serde_json::from_str::<Value>(raw) else {
        return PicartoFrameAction::Events(Vec::new());
    };
    if root.get("success").and_then(Value::as_bool) == Some(false)
        && root.get("code").and_then(Value::as_str) == Some(REFUSED_CODE)
    {
        return PicartoFrameAction::TokenRefused;
    }

    let frame_type = root
        .get("type")
        .or_else(|| root.get("t"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let payload = root.get("messages").or_else(|| root.get("m"));

    // Skip history pages
    if is_js_truthy(root.get("paginated").or_else(|| root.get("p"))) {
        return PicartoFrameAction::Events(Vec::new());
    }

    let mut events = Vec::new();
    match frame_type {
        "c" | "ct" => {
            if let Some(arr) = payload.and_then(Value::as_array) {
                for line in arr {
                    if let Some(ev) = parse_line(line, channel_name) {
                        events.push(ev);
                    }
                }
            }
        }
        "system" => {
            if root.get("c").and_then(Value::as_str) == Some("b") {
                return PicartoFrameAction::Events(Vec::new());
            }
            if let Some(arr) = payload.and_then(Value::as_array) {
                for line in arr {
                    if line.get("t").is_some() {
                        if let Some(ev) = parse_line(line, channel_name) {
                            events.push(ev);
                        }
                    }
                }
            }
        }
        "raid" => {
            if let Some(ev) = parse_raid(payload) {
                events.push(ev);
            }
        }
        "ns" => {
            if let Some(ev) = parse_subscription(payload) {
                events.push(ev);
            }
        }
        _ => {}
    }

    PicartoFrameAction::Events(events)
}

pub fn decode_events(bytes: &[u8]) -> Vec<DanmakuEvent> {
    let text = String::from_utf8_lossy(bytes);
    match decode_frame(&text, "") {
        PicartoFrameAction::Events(evs) => evs,
        PicartoFrameAction::TokenRefused => Vec::new(),
    }
}

fn parse_line(line: &Value, channel_name: &str) -> Option<DanmakuEvent> {
    let obj = line.as_object()?;
    let line_type = obj.get("t").and_then(Value::as_str);
    let is_tip = line_type == Some("ct")
        || ((line_type.is_none() || line_type == Some("c")) && is_js_truthy(obj.get("v")));

    if is_tip {
        return parse_tip(obj, channel_name);
    }

    match line_type {
        None | Some("c") => {
            let text = obj.get("m").and_then(Value::as_str)?.trim();
            if text.is_empty() {
                return None;
            }
            let sender = scalar_string(obj.get("n"));
            let ts_ms = obj
                .get("d")
                .and_then(Value::as_i64)
                .filter(|t| *t > 0)
                .unwrap_or(0) as u64;
            let color_rgb = obj
                .get("k")
                .and_then(Value::as_str)
                .map(parse_hex_color)
                .unwrap_or(0xFFFFFF);
            Some(DanmakuEvent {
                id: ts_ms,
                kind: DanmakuKind::Chat,
                sender,
                text: text.to_string(),
                color_rgb,
                repeat_count: 1,
                timestamp_ms: ts_ms,
            })
        }
        Some("system") => parse_system(obj),
        _ => None,
    }
}

fn parse_tip(obj: &serde_json::Map<String, Value>, channel_name: &str) -> Option<DanmakuEvent> {
    let chips = obj.get("x").and_then(Value::as_i64).filter(|x| *x > 0)?;
    let raw_text = obj.get("m").and_then(Value::as_str).unwrap_or("").trim();
    let receiver = scalar_string(obj.get("rn"));
    let elsewhere = !receiver.is_empty()
        && !channel_name.is_empty()
        && !receiver.eq_ignore_ascii_case(channel_name);
    let text = if elsewhere {
        if raw_text.is_empty() {
            format!("[{chips} Kudos -> {receiver}]")
        } else {
            format!("[{chips} Kudos -> {receiver}] {raw_text}")
        }
    } else if raw_text.is_empty() {
        format!("[{chips} Kudos]")
    } else {
        format!("[{chips} Kudos] {raw_text}")
    };
    let ts_ms = obj
        .get("d")
        .and_then(Value::as_i64)
        .filter(|t| *t > 0)
        .unwrap_or(0) as u64;
    Some(DanmakuEvent {
        id: ts_ms,
        kind: DanmakuKind::SuperChat,
        sender: scalar_string(obj.get("n")),
        text,
        color_rgb: 0xFFD700,
        repeat_count: 1,
        timestamp_ms: ts_ms,
    })
}

fn parse_system(obj: &serde_json::Map<String, Value>) -> Option<DanmakuEvent> {
    let mut text = obj.get("m").and_then(Value::as_str)?.to_string();
    if obj.get("ic").and_then(Value::as_array).is_some() {
        text = text.replace("{icon}", "");
    }
    if let Some(links) = obj.get("l").and_then(Value::as_array) {
        let mut idx = 0usize;
        while let Some(pos) = text.find("{link}") {
            let target = links
                .get(2 * idx + 1)
                .or_else(|| links.first())
                .and_then(|v| v.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            text.replace_range(pos..pos + 6, target);
            idx += 1;
        }
    }
    let cleaned = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        return None;
    }
    Some(DanmakuEvent {
        id: 0,
        kind: DanmakuKind::System,
        sender: String::new(),
        text: cleaned,
        color_rgb: 0xFFFFFF,
        repeat_count: 1,
        timestamp_ms: 0,
    })
}

fn parse_raid(payload: Option<&Value>) -> Option<DanmakuEvent> {
    let obj = payload?.as_object()?;
    let text = obj
        .get("m")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            let from = scalar_string(obj.get("n"));
            let to = scalar_string(obj.get("rn"));
            if !from.is_empty() && !to.is_empty() {
                Some(format!("{from} raided {to}"))
            } else {
                None
            }
        })?;
    Some(DanmakuEvent {
        id: 0,
        kind: DanmakuKind::System,
        sender: String::new(),
        text,
        color_rgb: 0xFFFFFF,
        repeat_count: 1,
        timestamp_ms: 0,
    })
}

fn parse_subscription(payload: Option<&Value>) -> Option<DanmakuEvent> {
    let obj = payload?.as_object()?;
    let sender = scalar_string(obj.get("sn"));
    let channel = scalar_string(obj.get("n"));
    let receiver = scalar_string(obj.get("gn"));
    if is_js_truthy(obj.get("sg")) {
        let count = obj
            .get("sc")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        let text = if count > 0 && !channel.is_empty() {
            format!(
                "{} gifted {count} sub(s) to {channel}",
                if sender.is_empty() {
                    "Anonymous"
                } else {
                    &sender
                }
            )
        } else if !receiver.is_empty() && !channel.is_empty() {
            format!(
                "{} gifted a sub to {receiver} ({channel})",
                if sender.is_empty() {
                    "Anonymous"
                } else {
                    &sender
                }
            )
        } else {
            return None;
        };
        return Some(DanmakuEvent {
            id: 0,
            kind: DanmakuKind::System,
            sender,
            text,
            color_rgb: 0xFFFFFF,
            repeat_count: 1,
            timestamp_ms: 0,
        });
    }
    if sender.is_empty() || channel.is_empty() {
        return None;
    }
    Some(DanmakuEvent {
        id: 0,
        kind: DanmakuKind::System,
        sender: sender.clone(),
        text: format!("{sender} subscribed to {channel}"),
        color_rgb: 0xFFFFFF,
        repeat_count: 1,
        timestamp_ms: 0,
    })
}

fn scalar_string(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn is_js_truthy(val: Option<&Value>) -> bool {
    match val {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v != 0.0 && !v.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn parse_hex_color(raw: &str) -> u32 {
    let hex = raw.trim().trim_start_matches('#');
    if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut expanded = String::with_capacity(6);
        for ch in hex.chars() {
            expanded.push(ch);
            expanded.push(ch);
        }
        return u32::from_str_radix(&expanded, 16).unwrap_or(0xFFFFFF);
    }
    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return u32::from_str_radix(hex, 16).unwrap_or(0xFFFFFF);
    }
    0xFFFFFF
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_chat_tip_and_skips_paginated_history() {
        let chat = r#"{"t":"c","m":[{"t":"c","n":"Artist","m":"hi!","k":"66AFFF","d":1700001},{"t":"ct","n":"Patron","x":100,"m":"nice art","rn":"OtherRoom","d":1700002}]}"#;
        let PicartoFrameAction::Events(evs) = decode_frame(chat, "MyRoom") else {
            panic!("expected events");
        };
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].color_rgb, 0x66AFFF);
        assert_eq!(evs[1].kind, DanmakuKind::SuperChat);
        assert!(evs[1].text.contains("100 Kudos -> OtherRoom"));

        let hist = r#"{"t":"c","p":1,"m":[{"t":"c","n":"Old","m":"skip me"}]}"#;
        assert_eq!(
            decode_frame(hist, "MyRoom"),
            PicartoFrameAction::Events(vec![])
        );
        assert_eq!(
            decode_frame(r#"{"success":false,"code":"JWT_TOKEN"}"#, "MyRoom"),
            PicartoFrameAction::TokenRefused
        );
    }
}
