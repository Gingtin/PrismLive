//! 17LIVE Ably realtime JSON v3 WebSocket codec (gzip+base64 message payloads).

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};
use serde_json::{json, Value};

use crate::protocol::wire::{bounded_gzip_decode, now_ms, MAX_DECOMPRESSED_BYTES};

pub const AUTH_URL: &str = "https://api-dsa.17app.co/api/v1/messenger/auth";
pub const PRIMARY_WS_URL: &str = "wss://17media.realtime.ably.net/?format=json&heartbeats=true&v=3";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeventeenLiveSignal {
    None,
    Connected,
    Attached,
    Detached,
    Disconnected,
    Error,
    Reauthorize,
}

#[derive(Debug)]
pub struct SeventeenLiveFrame {
    pub signal: SeventeenLiveSignal,
    pub events: Vec<DanmakuEvent>,
    pub ended: bool,
    pub error: Option<String>,
}

impl Default for SeventeenLiveFrame {
    fn default() -> Self {
        Self {
            signal: SeventeenLiveSignal::None,
            events: Vec::new(),
            ended: false,
            error: None,
        }
    }
}

pub fn parse_auth_token(body: &str) -> PrismResult<String> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "seventeenlive".to_string(),
        message: format!("messenger/auth invalid json: {e}"),
    })?;
    let data = root.get("data").unwrap_or(&root);
    let provider = data.get("provider").and_then(Value::as_i64).unwrap_or(0);
    if provider != 1 {
        return Err(PrismError::Parse {
            platform: "seventeenlive".to_string(),
            message: format!("messenger/auth unsupported provider={provider}"),
        });
    }
    let token = data
        .get("token")
        .and_then(Value::as_str)
        .filter(|s| {
            !s.is_empty() && s.len() <= 4096 && s.bytes().all(|b| (0x21..=0x7e).contains(&b))
        })
        .ok_or_else(|| PrismError::Parse {
            platform: "seventeenlive".to_string(),
            message: "messenger/auth missing valid ably token".to_string(),
        })?;
    Ok(token.to_string())
}

pub fn with_token(base_url: &str, token: &str) -> String {
    if let Ok(mut parsed) = url::Url::parse(base_url) {
        let existing: Vec<(String, String)> = parsed
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        parsed.query_pairs_mut().clear();
        parsed.query_pairs_mut().append_pair("access_token", token);
        for (k, v) in existing {
            if k != "access_token" {
                parsed.query_pairs_mut().append_pair(&k, &v);
            }
        }
        parsed.to_string()
    } else {
        format!("{base_url}&access_token={token}")
    }
}

pub fn attach_frame(room_id: &str) -> String {
    json!({
        "action": 10,
        "channel": room_id
    })
    .to_string()
}

pub fn reauth_frame(token: &str) -> String {
    json!({
        "action": 17,
        "auth": { "accessToken": token }
    })
    .to_string()
}

fn decode_gzip_payload(data: &str) -> Option<Value> {
    let raw = BASE64.decode(data.trim().as_bytes()).ok()?;
    let inflated = bounded_gzip_decode(&raw, MAX_DECOMPRESSED_BYTES).ok()?;
    serde_json::from_slice::<Value>(&inflated)
        .ok()
        .filter(Value::is_object)
}

fn parse_color(v: Option<&Value>) -> u32 {
    let raw = v.and_then(Value::as_str).unwrap_or("").trim();
    let hex = raw.strip_prefix('#').unwrap_or(raw);
    match hex.len() {
        6 => u32::from_str_radix(hex, 16).unwrap_or(0xFF_FFFF),
        8 => u32::from_str_radix(&hex[2..], 16).unwrap_or(0xFF_FFFF),
        _ => 0xFF_FFFF,
    }
}

fn decode_entry(payload: &Value) -> (Option<DanmakuEvent>, bool) {
    let msg_type = payload.get("type").and_then(Value::as_i64).unwrap_or(0);
    match msg_type {
        3 => {
            let Some(comment) = payload.get("commentMsg").and_then(Value::as_object) else {
                return (None, false);
            };
            if comment.get("isDirty").and_then(Value::as_bool) == Some(true)
                || comment.get("isDirtyWord").and_then(Value::as_bool) == Some(true)
                || comment.get("isDirtyUser").and_then(Value::as_bool) == Some(true)
            {
                return (None, false);
            }
            let inner = comment.get("comment").and_then(Value::as_object);
            let mut text = comment
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if text.is_empty() {
                if let Some(t) = inner.and_then(|c| c.get("text")).and_then(Value::as_str) {
                    text = t.trim().to_string();
                }
            }
            if text.is_empty() {
                return (None, false);
            }
            let user = comment.get("displayUser").and_then(Value::as_object);
            let sender = user
                .and_then(|u| u.get("displayName"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| user.and_then(|u| u.get("openID")).and_then(Value::as_str))
                .unwrap_or("")
                .to_string();
            let barrage = comment.get("barrage").and_then(Value::as_object);
            let point = barrage
                .and_then(|b| b.get("point"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let is_sc =
                comment.get("barrageStyle").and_then(Value::as_bool) == Some(true) && point > 0;
            let ts = comment
                .get("sendTime")
                .and_then(Value::as_u64)
                .filter(|&t| t > 0)
                .unwrap_or_else(now_ms);
            let ev = DanmakuEvent {
                id: 0,
                kind: if is_sc {
                    DanmakuKind::SuperChat
                } else {
                    DanmakuKind::Chat
                },
                sender,
                text: if is_sc {
                    format!("{text} ({point} coins)")
                } else {
                    text
                },
                color_rgb: parse_color(inner.and_then(|c| c.get("textColor"))),
                repeat_count: 1,
                timestamp_ms: ts,
            };
            (Some(ev), false)
        }
        13 => {
            let Some(gift) = payload.get("giftMsg").and_then(Value::as_object) else {
                return (None, false);
            };
            let gid = gift
                .get("giftID")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if gid.is_empty() {
                return (None, false);
            }
            let user = gift.get("displayUser").and_then(Value::as_object);
            let sender = user
                .and_then(|u| u.get("displayName"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| user.and_then(|u| u.get("openID")).and_then(Value::as_str))
                .unwrap_or("")
                .to_string();
            let ev = DanmakuEvent {
                id: 0,
                kind: DanmakuKind::Gift,
                sender,
                text: format!("{gid} ×1"),
                color_rgb: 0xFFD700,
                repeat_count: 1,
                timestamp_ms: now_ms(),
            };
            (Some(ev), false)
        }
        5 => (
            Some(DanmakuEvent {
                id: 0,
                kind: DanmakuKind::System,
                sender: String::new(),
                text: "直播已结束".to_string(),
                color_rgb: 0xFF_FFFF,
                repeat_count: 1,
                timestamp_ms: now_ms(),
            }),
            true,
        ),
        _ => (None, false),
    }
}

pub fn decode_frame(text: &str, room_id: &str) -> SeventeenLiveFrame {
    let Ok(root) = serde_json::from_str::<Value>(text) else {
        return SeventeenLiveFrame::default();
    };
    let action = root.get("action").and_then(Value::as_i64).unwrap_or(-1);
    let channel = root.get("channel").and_then(Value::as_str);
    let ours = room_id.is_empty() || channel == Some(room_id);
    let err_str = root.get("error").and_then(Value::as_object).map(|e| {
        let code = e.get("code").and_then(Value::as_i64).unwrap_or(0);
        let msg = e.get("message").and_then(Value::as_str).unwrap_or("");
        format!("{code} {msg}").trim().to_string()
    });
    match action {
        4 => SeventeenLiveFrame {
            signal: SeventeenLiveSignal::Connected,
            error: err_str,
            ..SeventeenLiveFrame::default()
        },
        6 => SeventeenLiveFrame {
            signal: SeventeenLiveSignal::Disconnected,
            error: err_str,
            ..SeventeenLiveFrame::default()
        },
        9 if channel.is_none() || ours => SeventeenLiveFrame {
            signal: SeventeenLiveSignal::Error,
            error: err_str,
            ..SeventeenLiveFrame::default()
        },
        11 if ours => SeventeenLiveFrame {
            signal: SeventeenLiveSignal::Attached,
            error: err_str,
            ..SeventeenLiveFrame::default()
        },
        13 if ours => SeventeenLiveFrame {
            signal: SeventeenLiveSignal::Detached,
            error: err_str,
            ..SeventeenLiveFrame::default()
        },
        17 => SeventeenLiveFrame {
            signal: SeventeenLiveSignal::Reauthorize,
            ..SeventeenLiveFrame::default()
        },
        15 if ours => {
            let mut events = Vec::new();
            let mut ended = false;
            if let Some(items) = root.get("messages").and_then(Value::as_array) {
                for item in items.iter().take(256) {
                    let Some(enc) = item.get("data").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(payload) = decode_gzip_payload(enc) else {
                        continue;
                    };
                    let (ev_opt, is_end) = decode_entry(&payload);
                    if is_end {
                        ended = true;
                    }
                    if let Some(ev) = ev_opt {
                        events.push(ev);
                    }
                }
            }
            SeventeenLiveFrame {
                signal: SeventeenLiveSignal::None,
                events,
                ended,
                error: None,
            }
        }
        _ => SeventeenLiveFrame::default(),
    }
}

pub fn decode_events(packet: &[u8]) -> Vec<DanmakuEvent> {
    decode_frame(&String::from_utf8_lossy(packet), "").events
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn decodes_ably_gzip_base64_comment_and_gift() {
        let tok = parse_auth_token(r#"{"provider":1,"token":"ably_tok_1"}"#).unwrap();
        assert!(with_token(PRIMARY_WS_URL, &tok).contains("access_token=ably_tok_1"));

        let payload = json!({
            "type": 3,
            "commentMsg": {
                "content": "こんにちは",
                "barrageStyle": true,
                "barrage": { "point": 50 },
                "sendTime": 1_700_000_000_000u64,
                "displayUser": { "displayName": "Yuki" }
            }
        })
        .to_string();
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(payload.as_bytes()).unwrap();
        let b64 = BASE64.encode(gz.finish().unwrap());
        let frame = json!({
            "action": 15,
            "channel": "room42",
            "messages": [{ "data": b64 }]
        })
        .to_string();
        let parsed = decode_frame(&frame, "room42");
        assert_eq!(parsed.events.len(), 1);
        assert_eq!(parsed.events[0].kind, DanmakuKind::SuperChat);
        assert_eq!(parsed.events[0].sender, "Yuki");
        assert!(parsed.events[0].text.contains("50 coins"));
    }
}
