//! TwitCasting `eventpubsuburl.php` + `event.pubsub` JSON array WebSocket codec.

use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};
use serde_json::Value;

pub const PUBSUB_URL: &str = "https://twitcasting.tv/eventpubsuburl.php";

pub fn parse_pubsub_ws_url(body: &str) -> PrismResult<String> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "twitcasting".to_string(),
        message: format!("eventpubsuburl invalid json: {e}"),
    })?;
    let raw = root
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.starts_with("wss://") && s.contains("twitcasting.tv"))
        .ok_or_else(|| PrismError::Parse {
            platform: "twitcasting".to_string(),
            message: "eventpubsuburl missing wss url".to_string(),
        })?;
    if raw.contains("gift=1") {
        Ok(raw.to_string())
    } else if raw.contains('?') {
        Ok(format!("{raw}&gift=1"))
    } else {
        Ok(format!("{raw}?gift=1"))
    }
}

fn sender_name(obj: Option<&Value>) -> String {
    let Some(o) = obj else {
        return String::new();
    };
    o.get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| o.get("screenName").and_then(Value::as_str))
        .unwrap_or("")
        .trim()
        .to_string()
}

pub fn decode_frame(text: &str) -> Vec<DanmakuEvent> {
    let Ok(val) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let slice: Vec<&Value> = match val.as_array() {
        Some(arr) => arr.iter().collect(),
        None => vec![&val],
    };
    let mut out = Vec::new();
    for ev in slice {
        let ts = ev
            .get("createdAt")
            .and_then(Value::as_u64)
            .filter(|&t| t > 0)
            .unwrap_or_else(crate::protocol::wire::now_ms);
        match ev.get("type").and_then(Value::as_str).unwrap_or("") {
            "comment" => {
                let msg = ev
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if msg.is_empty() {
                    continue;
                }
                out.push(DanmakuEvent {
                    id: ev.get("id").and_then(Value::as_u64).unwrap_or(0),
                    kind: DanmakuKind::Chat,
                    sender: sender_name(ev.get("author")),
                    text: msg.to_string(),
                    color_rgb: 0xFF_FFFF,
                    repeat_count: 1,
                    timestamp_ms: ts,
                });
            }
            "gift" => {
                let item = ev.get("item").unwrap_or(&Value::Null);
                if item.get("showsSenderInfo").and_then(Value::as_bool) == Some(false) {
                    continue;
                }
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if name.is_empty() {
                    continue;
                }
                let user = sender_name(ev.get("sender"));
                out.push(DanmakuEvent {
                    id: 0,
                    kind: DanmakuKind::Gift,
                    sender: user.clone(),
                    text: format!("{name} ×1"),
                    color_rgb: 0xFFD700,
                    repeat_count: 1,
                    timestamp_ms: ts,
                });
                let words = ev
                    .get("plainMessage")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if !words.is_empty() {
                    out.push(DanmakuEvent {
                        id: 0,
                        kind: DanmakuKind::Chat,
                        sender: user,
                        text: words.to_string(),
                        color_rgb: 0xFF_FFFF,
                        repeat_count: 1,
                        timestamp_ms: ts,
                    });
                }
            }
            _ => {}
        }
    }
    out
}

pub fn decode_events(packet: &[u8]) -> Vec<DanmakuEvent> {
    decode_frame(&String::from_utf8_lossy(packet))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_twitcasting_pubsub_comments_and_gifts() {
        let u = parse_pubsub_ws_url(
            r#"{"url":"wss://edge.twitcasting.tv/event.pubsub/v1/streams/123/events?token=t"}"#,
        )
        .unwrap();
        assert!(u.ends_with("&gift=1"));

        let payload = r#"[
            {"type":"comment","id":5,"message":"初見です","createdAt":1700000001000,"author":{"name":"Taro"}},
            {"type":"gift","item":{"name":"お茶","showsSenderInfo":true},"sender":{"name":"Hanako"},"plainMessage":"応援"}
        ]"#;
        let evs = decode_frame(payload);
        assert_eq!(evs.len(), 3);
        assert_eq!(evs[0].text, "初見です");
        assert_eq!(evs[1].kind, DanmakuKind::Gift);
        assert_eq!(evs[2].text, "応援");
    }
}
