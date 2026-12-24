//! Kuaishou mobile comment feed codec (`wap/live/feed`, HTTP polling).

use prism_core_types::{DanmakuEvent, DanmakuKind};
use serde_json::Value;

pub fn parse_feed_batch(raw: &str) -> Result<(Vec<DanmakuEvent>, Option<String>, u64), String> {
    let mut val: Value = serde_json::from_str(raw).map_err(|e| format!("invalid json: {e}"))?;
    for _ in 0..4 {
        if let Value::String(inner) = val {
            val = serde_json::from_str(&inner).map_err(|e| format!("nested json error: {e}"))?;
        } else if let Some(inner) = val.get("data").filter(|v| v.is_object() || v.is_string()) {
            val = inner.clone();
        } else {
            break;
        }
    }
    let payload = &val;
    let obj = payload
        .as_object()
        .ok_or_else(|| "kuaishou feed invalid shape".to_string())?;
    let result = obj
        .get("result")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
        })
        .unwrap_or(-1);
    if result != 1 {
        return Err(format!("kuaishou feed rejected: result={result}"));
    }
    let cursor = obj
        .get("cursor")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let pull_secs = obj
        .get("pullCycleSeconds")
        .and_then(|v| v.as_u64())
        .unwrap_or(3)
        .clamp(1, 10);

    let mut events = Vec::new();
    if let Some(feeds) = obj.get("liveStreamFeeds").and_then(Value::as_array) {
        for item in feeds {
            let kind_str = item
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let kind = match kind_str.as_str() {
                "comment" => DanmakuKind::Chat,
                "gift" => DanmakuKind::Gift,
                _ => continue,
            };
            let text = item
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if text.is_empty() {
                continue;
            }
            let author = item.get("author");
            let sender = author
                .and_then(|a| a.get("userName"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("快手用户")
                .to_string();
            let ts_ms = item
                .get("time")
                .and_then(Value::as_i64)
                .filter(|t| *t > 0)
                .unwrap_or(0) as u64;
            events.push(DanmakuEvent {
                id: ts_ms,
                kind,
                sender,
                text: text.to_string(),
                color_rgb: 0xFFFFFF,
                repeat_count: 1,
                timestamp_ms: ts_ms,
            });
        }
    }
    Ok((events, cursor, pull_secs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_double_encoded_kuaishou_feed_batch() {
        let inner = r#"{"result":1,"cursor":"c2","pullCycleSeconds":4,"liveStreamFeeds":[{"type":"comment","content":"666","time":1700001,"author":{"userName":"老铁"}},{"type":"gift","content":"送出鲜花","time":1700002,"author":{"userName":"大哥"}},{"type":"like","content":"skip"}]}"#;
        let outer = serde_json::json!({ "data": inner }).to_string();
        let (evs, cursor, secs) = parse_feed_batch(&outer).unwrap();
        assert_eq!(cursor.as_deref(), Some("c2"));
        assert_eq!(secs, 4);
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].sender, "老铁");
        assert_eq!(evs[1].kind, DanmakuKind::Gift);
    }
}
