//! Steam Broadcasts windowed HTTP chat log polling codec (`getchatinfo` + `view_url_template`).

use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};
use serde_json::Value;

pub fn parse_chat_info(body: &str) -> PrismResult<String> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "steambroadcast".to_string(),
        message: format!("getchatinfo invalid json: {e}"),
    })?;
    let ok = root
        .get("success")
        .is_some_and(|v| v.as_i64() == Some(1) || v.as_str() == Some("1"));
    if !ok {
        return Err(PrismError::Parse {
            platform: "steambroadcast".to_string(),
            message: "getchatinfo returned non-success".to_string(),
        });
    }
    let tmpl = root
        .get("view_url_template")
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("https://") && s.contains("{0}"))
        .ok_or_else(|| PrismError::Parse {
            platform: "steambroadcast".to_string(),
            message: "getchatinfo missing valid view_url_template".to_string(),
        })?;
    Ok(tmpl.to_string())
}

pub fn window_url(template: &str, time: u64) -> String {
    template.replacen("{0}", &time.to_string(), 1)
}

pub fn parse_window(body: &str) -> PrismResult<(Vec<DanmakuEvent>, u64, u64)> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "steambroadcast".to_string(),
        message: format!("chat window invalid json: {e}"),
    })?;
    let next = root
        .get("next_request")
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        })
        .ok_or_else(|| PrismError::Parse {
            platform: "steambroadcast".to_string(),
            message: "chat window missing next_request".to_string(),
        })?;
    let delay_ms = root
        .get("initial_delay")
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        })
        .unwrap_or(5000)
        .clamp(1000, 15000);
    let mut events = Vec::new();
    if let Some(msgs) = root.get("messages").and_then(Value::as_array) {
        let ts = crate::protocol::wire::now_ms();
        for entry in msgs {
            let text = entry
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if text.is_empty() {
                continue;
            }
            let sender = entry
                .get("persona_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            events.push(DanmakuEvent {
                id: 0,
                kind: DanmakuKind::Chat,
                sender,
                text: text.to_string(),
                color_rgb: 0xFF_FFFF,
                repeat_count: 1,
                timestamp_ms: ts,
            });
        }
    }
    Ok((events, next, delay_ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steam_chat_info_and_window() {
        let info = r#"{"success":1,"view_url_template":"https://steambroadcastchat.akamaized.net/chat/1/messages/{0}?chat_origin=a"}"#;
        let tmpl = parse_chat_info(info).unwrap();
        assert!(window_url(&tmpl, 0).contains("/messages/0?"));

        let win = r#"{"next_request":10500,"initial_delay":3000,"messages":[{"steamid":"765","persona_name":"Alex","msg":"GLHF"}]}"#;
        let (evs, next, delay) = parse_window(win).unwrap();
        assert_eq!(next, 10500);
        assert_eq!(delay, 3000);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].text, "GLHF");
    }
}
