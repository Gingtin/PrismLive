//! PandaLive (PandaTV) Centrifugo 3 JSON protocol codec.
//!
//! Frames may contain multiple newline-delimited JSON objects.

use prism_core_types::{DanmakuEvent, DanmakuKind};
use serde_json::{json, Value};

pub const CONNECT_ID: u64 = 1;
pub const SUBSCRIBE_ID: u64 = 2;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PandaDecodedFrame {
    pub events: Vec<DanmakuEvent>,
    pub joined: bool,
    pub refusal: Option<String>,
    pub expires_in_secs: Option<u64>,
}

pub fn encode_connect(token: &str) -> String {
    json!({
        "params": {
            "token": token,
            "name": "js"
        },
        "id": CONNECT_ID
    })
    .to_string()
}

pub fn encode_subscribe(channel: &str) -> String {
    json!({
        "method": 1,
        "params": {
            "channel": channel
        },
        "id": SUBSCRIBE_ID
    })
    .to_string()
}

pub fn encode_ping(id: u64) -> String {
    json!({
        "method": 7,
        "id": id
    })
    .to_string()
}

pub fn decode_frame(raw: &str, expected_channel: &str) -> PandaDecodedFrame {
    let mut out = PandaDecodedFrame::default();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(obj) = val.as_object() else {
            continue;
        };
        if let Some(id) = obj.get("id").and_then(Value::as_u64) {
            if id != CONNECT_ID && id != SUBSCRIBE_ID {
                continue;
            }
            if let Some(err) = obj.get("error") {
                if out.refusal.is_none() {
                    let prefix = if id == CONNECT_ID {
                        "connect"
                    } else {
                        "subscribe"
                    };
                    let detail = if let Some(m) = err.as_object() {
                        format!(
                            "{} {}",
                            scalar_string(m.get("code")),
                            scalar_string(m.get("message"))
                        )
                        .trim()
                        .to_string()
                    } else {
                        err.to_string()
                    };
                    out.refusal = Some(format!("{prefix}: {detail}"));
                }
            } else if id == SUBSCRIBE_ID {
                out.joined = true;
            } else if let Some(res) = obj.get("result").and_then(Value::as_object) {
                if res.get("expires").and_then(Value::as_bool) == Some(true) {
                    if let Some(ttl) = res.get("ttl").and_then(Value::as_u64).filter(|v| *v > 0) {
                        out.expires_in_secs = Some(ttl);
                    }
                }
            }
            continue;
        }

        let Some(result) = obj.get("result").and_then(Value::as_object) else {
            continue;
        };
        if result.get("type").is_some() {
            continue;
        }
        let chan = scalar_string(result.get("channel"));
        if !expected_channel.is_empty() && chan != expected_channel {
            continue;
        }
        if let Some(pub_obj) = result.get("data").and_then(Value::as_object) {
            if let Some(ev) = parse_chat(pub_obj) {
                out.events.push(ev);
            }
            out.events.extend(parse_hearts(pub_obj));
        }
    }
    out
}

pub fn decode_events(bytes: &[u8]) -> Vec<DanmakuEvent> {
    let text = String::from_utf8_lossy(bytes);
    decode_frame(&text, "").events
}

fn parse_chat(pub_obj: &serde_json::Map<String, Value>) -> Option<DanmakuEvent> {
    let msg = pub_obj.get("data")?.as_object()?;
    let msg_type = msg.get("type").and_then(Value::as_str)?;
    if !matches!(msg_type, "bj" | "chatter" | "manager" | "support") {
        return None;
    }
    let mut text = scalar_string(msg.get("message"));
    if text.is_empty() {
        text = first_emoticon(msg.get("emoticon"));
    }
    if text.is_empty() {
        return None;
    }
    let ts_ms = msg
        .get("created_at")
        .and_then(Value::as_i64)
        .filter(|t| *t > 0)
        .map(|s| s.saturating_mul(1000) as u64)
        .unwrap_or(0);
    let offset = pub_obj
        .get("offset")
        .and_then(Value::as_u64)
        .unwrap_or(ts_ms);
    Some(DanmakuEvent {
        id: offset,
        kind: DanmakuKind::Chat,
        sender: scalar_string(msg.get("nk")),
        text,
        color_rgb: 0xFFFFFF,
        repeat_count: 1,
        timestamp_ms: ts_ms,
    })
}

fn parse_hearts(pub_obj: &serde_json::Map<String, Value>) -> Vec<DanmakuEvent> {
    let Some(msg) = pub_obj.get("data").and_then(Value::as_object) else {
        return Vec::new();
    };
    if msg.get("type").and_then(Value::as_str) != Some("SponCoin") {
        return Vec::new();
    }
    let raw_sponsor = scalar_string(msg.get("message"));
    let Ok(sponsor) = serde_json::from_str::<Value>(&raw_sponsor) else {
        return Vec::new();
    };
    let Some(s_obj) = sponsor.as_object() else {
        return Vec::new();
    };
    let coin = s_obj.get("coin").and_then(Value::as_u64).unwrap_or(0);
    let nick = scalar_string(s_obj.get("nick"));
    if coin == 0 || nick.is_empty() {
        return Vec::new();
    }
    let ts_ms = msg
        .get("created_at")
        .and_then(Value::as_i64)
        .filter(|t| *t > 0)
        .map(|s| s.saturating_mul(1000) as u64)
        .unwrap_or(0);
    let offset = pub_obj
        .get("offset")
        .and_then(Value::as_u64)
        .unwrap_or(ts_ms);
    let mut out = vec![DanmakuEvent {
        id: offset,
        kind: DanmakuKind::Gift,
        sender: nick.clone(),
        text: format!("하트 x{coin}"),
        color_rgb: 0xFF6FA3,
        repeat_count: coin.min(u32::MAX as u64) as u32,
        timestamp_ms: ts_ms,
    }];
    if let Some(words) = s_obj
        .get("heartMessage")
        .and_then(Value::as_object)
        .map(|hm| scalar_string(hm.get("message")))
        .filter(|w| !w.is_empty())
    {
        out.push(DanmakuEvent {
            id: offset,
            kind: DanmakuKind::Chat,
            sender: nick,
            text: words,
            color_rgb: 0xFFFFFF,
            repeat_count: 1,
            timestamp_ms: ts_ms,
        });
    }
    out
}

fn first_emoticon(val: Option<&Value>) -> String {
    let Some(map) = val.and_then(Value::as_object) else {
        return String::new();
    };
    for entry in map.values() {
        if let Some(name) = entry
            .as_object()
            .map(|o| scalar_string(o.get("name")))
            .filter(|s| !s.is_empty())
        {
            return format!("[{name}]");
        }
    }
    String::new()
}

fn scalar_string(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_newline_delimited_subscribe_chat_and_hearts() {
        let frame = concat!(
            r#"{"id":2,"result":{}}"#,
            "\n",
            r#"{"result":{"channel":"12345","data":{"offset":9,"data":{"type":"chatter","nk":"팬","message":"반가워요","created_at":1700000000}}}}"#,
            "\n",
            r#"{"result":{"channel":"12345","data":{"offset":10,"data":{"type":"SponCoin","message":"{\"nick\":\"큰손\",\"coin\":100,\"heartMessage\":{\"message\":\"화이팅\"}}","created_at":1700000001}}}}"#,
        );
        let decoded = decode_frame(frame, "12345");
        assert!(decoded.joined);
        assert_eq!(decoded.events.len(), 3);
        assert_eq!(decoded.events[0].text, "반가워요");
        assert_eq!(decoded.events[1].kind, DanmakuKind::Gift);
        assert_eq!(decoded.events[1].repeat_count, 100);
        assert_eq!(decoded.events[2].text, "화이팅");
    }

    #[test]
    fn reports_connect_refusal() {
        let d = decode_frame(
            r#"{"id":1,"error":{"code":109,"message":"token expired"}}"#,
            "12345",
        );
        assert!(d.refusal.as_deref().is_some_and(|r| r.contains("109")));
        assert!(!d.joined);
    }
}
