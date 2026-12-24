//! YouTube Live Chat InnerTube JSON parser (`next` + `live_chat/get_live_chat`).

use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};
use serde_json::Value;

fn plain_text(val: Option<&Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    if let Some(s) = v.get("simpleText").and_then(Value::as_str) {
        return s.to_string();
    }
    if let Some(runs) = v.get("runs").and_then(Value::as_array) {
        let mut out = String::new();
        for run in runs {
            if let Some(t) = run.get("text").and_then(Value::as_str) {
                out.push_str(t);
            } else if let Some(emoji) = run.get("emoji") {
                if let Some(shortcut) = emoji
                    .get("shortcuts")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .and_then(Value::as_str)
                {
                    out.push_str(shortcut);
                }
            }
        }
        return out;
    }
    String::new()
}

fn find_live_chat_renderer<'a>(node: &'a Value, visited: &mut usize) -> Option<&'a Value> {
    if *visited > 200_000 {
        return None;
    }
    *visited += 1;
    match node {
        Value::Object(map) => {
            if let Some(renderer) = map.get("liveChatRenderer") {
                return Some(renderer);
            }
            for v in map.values() {
                if let Some(found) = find_live_chat_renderer(v, visited) {
                    return Some(found);
                }
            }
        }
        Value::Array(arr) => {
            for v in arr {
                if let Some(found) = find_live_chat_renderer(v, visited) {
                    return Some(found);
                }
            }
        }
        _ => {}
    }
    None
}

fn extract_continuation(continuations: Option<&Value>) -> (Option<String>, Option<u64>) {
    let Some(first) = continuations
        .and_then(Value::as_array)
        .and_then(|a| a.first())
    else {
        return (None, None);
    };
    let Some(map) = first.as_object() else {
        return (None, None);
    };
    for val in map.values() {
        if let Some(token) = val.get("continuation").and_then(Value::as_str) {
            let timeout = val.get("timeoutMs").and_then(Value::as_u64);
            return (Some(token.to_string()), timeout);
        }
    }
    (None, None)
}

/// Parses an InnerTube `next` JSON response and returns the first live chat continuation token
/// (returns `Ok(None)` if live chat is disabled or is a replay).
pub fn parse_next_continuation(body: &str) -> PrismResult<Option<String>> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "youtube".to_string(),
        message: format!("next invalid json: {e}"),
    })?;
    let mut visited = 0usize;
    let Some(renderer) = find_live_chat_renderer(&root, &mut visited) else {
        return Ok(None);
    };
    if renderer.get("isReplay").and_then(Value::as_bool) == Some(true) {
        return Ok(None);
    }
    let (token, _) = extract_continuation(renderer.get("continuations"));
    Ok(token)
}

/// Parses an InnerTube `live_chat/get_live_chat` JSON response into
/// `(events, next_continuation, timeout_ms)`.
pub fn parse_live_chat_poll(
    body: &str,
) -> PrismResult<(Vec<DanmakuEvent>, Option<String>, Option<u64>)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "youtube".to_string(),
        message: format!("get_live_chat invalid json: {e}"),
    })?;
    let Some(cont) = root
        .get("continuationContents")
        .and_then(|c| c.get("liveChatContinuation"))
    else {
        return Ok((vec![], None, None));
    };

    let mut events = Vec::new();
    if let Some(actions) = cont.get("actions").and_then(Value::as_array) {
        for action in actions {
            let Some(item) = action.get("addChatItemAction").and_then(|a| a.get("item")) else {
                continue;
            };
            if let Some(chat) = item.get("liveChatTextMessageRenderer") {
                let text = plain_text(chat.get("message"));
                if !text.is_empty() {
                    events.push(DanmakuEvent {
                        id: 0,
                        kind: DanmakuKind::Chat,
                        sender: plain_text(chat.get("authorName")),
                        text,
                        color_rgb: 0xFF_FFFF,
                        repeat_count: 1,
                        timestamp_ms: 0,
                    });
                }
            } else if let Some(paid) = item.get("liveChatPaidMessageRenderer") {
                let amount = plain_text(paid.get("purchaseAmountText"));
                let msg = plain_text(paid.get("message"));
                let text = if amount.is_empty() {
                    msg
                } else if msg.is_empty() {
                    amount
                } else {
                    format!("[{amount}] {msg}")
                };
                if !text.is_empty() {
                    let color = paid
                        .get("headerBackgroundColor")
                        .and_then(Value::as_u64)
                        .map(|c| (c as u32) & 0x00FF_FFFF)
                        .unwrap_or(0xFF_B300);
                    events.push(DanmakuEvent {
                        id: 0,
                        kind: DanmakuKind::SuperChat,
                        sender: plain_text(paid.get("authorName")),
                        text,
                        color_rgb: color,
                        repeat_count: 1,
                        timestamp_ms: 0,
                    });
                }
            } else if let Some(member) = item.get("liveChatMembershipItemRenderer") {
                let primary = plain_text(member.get("headerPrimaryText"));
                let sub = plain_text(member.get("headerSubtext"));
                let text = if !primary.is_empty() { primary } else { sub };
                if !text.is_empty() {
                    events.push(DanmakuEvent {
                        id: 0,
                        kind: DanmakuKind::System,
                        sender: plain_text(member.get("authorName")),
                        text,
                        color_rgb: 0x00_BFA5,
                        repeat_count: 1,
                        timestamp_ms: 0,
                    });
                }
            }
        }
    }

    let (next_token, timeout_ms) = extract_continuation(cont.get("continuations"));
    Ok((events, next_token, timeout_ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_next_continuation_and_live_chat_poll_events() {
        let next_json = r#"{
            "contents": {
                "liveChatRenderer": {
                    "isReplay": false,
                    "continuations": [{
                        "reloadContinuationData": { "continuation": "tok-1" }
                    }]
                }
            }
        }"#;
        assert_eq!(
            parse_next_continuation(next_json).unwrap().as_deref(),
            Some("tok-1")
        );

        let poll_json = r#"{
            "continuationContents": {
                "liveChatContinuation": {
                    "actions": [
                        {
                            "addChatItemAction": {
                                "item": {
                                    "liveChatTextMessageRenderer": {
                                        "authorName": { "simpleText": "Listener" },
                                        "message": { "runs": [{ "text": "Great vibes" }] }
                                    }
                                }
                            }
                        },
                        {
                            "addChatItemAction": {
                                "item": {
                                    "liveChatPaidMessageRenderer": {
                                        "authorName": { "simpleText": "Supporter" },
                                        "purchaseAmountText": { "simpleText": "$5.00" },
                                        "message": { "runs": [{ "text": "Keep going!" }] },
                                        "headerBackgroundColor": 4278239141
                                    }
                                }
                            }
                        }
                    ],
                    "continuations": [{
                        "invalidationContinuationData": { "continuation": "tok-2", "timeoutMs": 3000 }
                    }]
                }
            }
        }"#;
        let (events, next, timeout) = parse_live_chat_poll(poll_json).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, DanmakuKind::Chat);
        assert_eq!(events[0].text, "Great vibes");
        assert_eq!(events[1].kind, DanmakuKind::SuperChat);
        assert_eq!(events[1].text, "[$5.00] Keep going!");
        assert_eq!(next.as_deref(), Some("tok-2"));
        assert_eq!(timeout, Some(3000));
    }
}
