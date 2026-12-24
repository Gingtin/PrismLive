//! Kick Pusher v7 WebSocket danmaku codec (`chatrooms.<cid>.v2`, `channel.<ch>`, `channel_<ch>`).

use prism_core_types::{DanmakuEvent, DanmakuKind};
use serde_json::{json, Value};

pub const PUSHER_ENDPOINT: &str =
    "wss://ws-us2.pusher.com/app/34bf7a0ff419a2a775b9?protocol=7&client=js&version=8.4.0&flash=false";
pub const PING_FRAME: &str = r#"{"event":"pusher:ping","data":{}}"#;
pub const PONG_FRAME: &str = r#"{"event":"pusher:pong","data":{}}"#;

pub enum KickFrameAction {
    None,
    Established,
    Ping,
    Joined,
    Error(String),
    Events(Vec<DanmakuEvent>),
}

pub fn subscribe_frame(channel: &str) -> String {
    json!({
        "event": "pusher:subscribe",
        "data": { "auth": "", "channel": channel }
    })
    .to_string()
}

pub fn chat_channel(chatroom_id: &str) -> String {
    format!("chatrooms.{chatroom_id}.v2")
}

pub fn broadcast_channel(channel_id: &str) -> String {
    format!("channel.{channel_id}")
}

pub fn kicks_channel(channel_id: &str) -> String {
    format!("channel_{channel_id}")
}

fn replace_emotes(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("[emote:") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 7..];
        let Some(end) = after.find(']') else {
            out.push_str(&rest[start..]);
            return out.trim().to_string();
        };
        let inside = &after[..end];
        if let Some((_, name)) = inside.split_once(':') {
            out.push_str(name);
        } else {
            out.push_str(&rest[start..start + 7 + end + 1]);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out.trim().to_string()
}

fn parse_color(v: Option<&Value>) -> u32 {
    let raw = v.and_then(Value::as_str).unwrap_or("").trim();
    let hex = raw.strip_prefix('#').unwrap_or(raw);
    u32::from_str_radix(hex, 16)
        .ok()
        .filter(|&c| c <= 0xFF_FFFF)
        .unwrap_or(0xFF_FFFF)
}

fn event_short_name(ev: &str) -> &str {
    ev.rsplit('\\').next().unwrap_or(ev)
}

fn decode_data_obj(v: Option<&Value>) -> Option<Value> {
    let val = v?;
    if val.is_object() {
        return Some(val.clone());
    }
    let s = val.as_str()?;
    serde_json::from_str::<Value>(s)
        .ok()
        .filter(Value::is_object)
}

pub fn decode_frame(text: &str, chatroom_id: &str) -> KickFrameAction {
    if text.len() > 256 * 1024 {
        return KickFrameAction::None;
    }
    let Ok(env) = serde_json::from_str::<Value>(text) else {
        return KickFrameAction::None;
    };
    let event = env.get("event").and_then(Value::as_str).unwrap_or("");
    let channel = env.get("channel").and_then(Value::as_str).unwrap_or("");
    match event {
        "pusher:connection_established" => return KickFrameAction::Established,
        "pusher:ping" => return KickFrameAction::Ping,
        "pusher:error" | "pusher_internal:subscription_error" => {
            let msg = decode_data_obj(env.get("data"))
                .and_then(|d| {
                    d.get("message")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                })
                .unwrap_or_default();
            return KickFrameAction::Error(format!("{event} {msg}").trim().to_string());
        }
        "pusher_internal:subscription_succeeded" => {
            if channel == chat_channel(chatroom_id) {
                return KickFrameAction::Joined;
            }
            return KickFrameAction::None;
        }
        _ => {}
    }

    let Some(payload) = decode_data_obj(env.get("data")) else {
        return KickFrameAction::None;
    };
    let short = event_short_name(event);
    let mut events = Vec::new();
    match short {
        "ChatMessageEvent" | "ChatMessageSentEvent" => {
            let line = payload
                .get("message")
                .filter(|v| v.is_object())
                .unwrap_or(&payload);
            let sender = payload
                .get("sender")
                .or_else(|| payload.get("user"))
                .unwrap_or(&Value::Null);
            let user = sender
                .get("username")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let raw_text = line
                .get("content")
                .or_else(|| line.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let content = replace_emotes(raw_text);
            if !user.is_empty() && !content.is_empty() {
                events.push(DanmakuEvent {
                    id: 0,
                    kind: DanmakuKind::Chat,
                    sender: user.to_string(),
                    text: content,
                    color_rgb: parse_color(sender.get("identity").and_then(|i| i.get("color"))),
                    repeat_count: 1,
                    timestamp_ms: crate::protocol::wire::now_ms(),
                });
            }
        }
        "KicksGifted" => {
            let user = payload
                .get("sender")
                .and_then(|s| s.get("username"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let gift = payload.get("gift").unwrap_or(&Value::Null);
            let gname = gift
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("Kicks");
            let amount = gift.get("amount").and_then(Value::as_u64).unwrap_or(0);
            let msg = replace_emotes(payload.get("message").and_then(Value::as_str).unwrap_or(""));
            if !user.is_empty() {
                let (kind, text) = if msg.is_empty() {
                    (DanmakuKind::Gift, format!("{gname} ×1 ({amount} Kicks)"))
                } else {
                    (DanmakuKind::SuperChat, format!("{msg} ({amount} Kicks)"))
                };
                events.push(DanmakuEvent {
                    id: 0,
                    kind,
                    sender: user.to_string(),
                    text,
                    color_rgb: 0x53FC18,
                    repeat_count: 1,
                    timestamp_ms: crate::protocol::wire::now_ms(),
                });
            }
        }
        "SubscriptionEvent" => {
            if let Some(u) = payload.get("username").and_then(Value::as_str) {
                let m = payload.get("months").and_then(Value::as_u64).unwrap_or(0);
                let text = if m > 1 {
                    format!("{u} 订阅了 {m} 个月")
                } else {
                    format!("{u} 订阅了频道")
                };
                events.push(DanmakuEvent {
                    id: 0,
                    kind: DanmakuKind::System,
                    sender: u.to_string(),
                    text,
                    color_rgb: 0x53FC18,
                    repeat_count: 1,
                    timestamp_ms: crate::protocol::wire::now_ms(),
                });
            }
        }
        "StopStreamBroadcast" => {
            events.push(DanmakuEvent {
                id: 0,
                kind: DanmakuKind::System,
                sender: String::new(),
                text: "直播已结束".to_string(),
                color_rgb: 0xFF_FFFF,
                repeat_count: 1,
                timestamp_ms: crate::protocol::wire::now_ms(),
            });
        }
        _ => {}
    }
    if events.is_empty() {
        KickFrameAction::None
    } else {
        KickFrameAction::Events(events)
    }
}

pub fn decode_events(packet: &[u8]) -> Vec<DanmakuEvent> {
    let text = String::from_utf8_lossy(packet);
    match decode_frame(&text, "") {
        KickFrameAction::Events(e) => e,
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_kick_pusher_chat_and_kicks() {
        let frame = r##"{"event":"App\\Events\\ChatMessageEvent","channel":"chatrooms.668.v2","data":"{\"id\":\"m1\",\"content\":\"Hi [emote:12:KEKW]\",\"sender\":{\"username\":\"Bob\",\"identity\":{\"color\":\"#00ff00\"}}}"}"##;
        match decode_frame(frame, "668") {
            KickFrameAction::Events(evs) => {
                assert_eq!(evs.len(), 1);
                assert_eq!(evs[0].sender, "Bob");
                assert_eq!(evs[0].text, "Hi KEKW");
                assert_eq!(evs[0].color_rgb, 0x00FF00);
            }
            _ => panic!("expected chat event"),
        }
        let kicks = r#"{"event":"KicksGifted","channel":"channel_9","data":"{\"sender\":{\"username\":\"Alice\"},\"gift\":{\"name\":\"Crown\",\"amount\":500},\"message\":\"Nice!\"}"}"#;
        match decode_frame(kicks, "668") {
            KickFrameAction::Events(evs) => {
                assert_eq!(evs[0].kind, DanmakuKind::SuperChat);
            }
            _ => panic!("expected superchat"),
        }
    }
}
