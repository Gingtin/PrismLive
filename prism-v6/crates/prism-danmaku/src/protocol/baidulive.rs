//! Baidu Live HLS-style JSON message list polling codec (`liveshowstatic.baidu.com`).

use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};
use serde_json::Value;
use url::Url;

use crate::protocol::wire::{bounded_gzip_decode, MAX_DECOMPRESSED_BYTES};

pub fn parse_playlist(text: &str, base_url: &str) -> PrismResult<Vec<Url>> {
    let base = Url::parse(base_url).map_err(|e| PrismError::Parse {
        platform: "baidulive".to_string(),
        message: format!("invalid playlist url: {e}"),
    })?;
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    if lines.next() != Some("#EXTM3U") {
        return Err(PrismError::Parse {
            platform: "baidulive".to_string(),
            message: "message list missing #EXTM3U".to_string(),
        });
    }
    let mut segments = Vec::new();
    for line in lines {
        if line.starts_with('#') {
            continue;
        }
        if let Ok(seg) = base.join(line) {
            if seg.scheme() == base.scheme() && seg.host_str() == base.host_str() {
                segments.push(seg);
            }
        }
    }
    Ok(segments)
}

fn inflate_twice_if_gzip(bytes: &[u8]) -> PrismResult<Vec<u8>> {
    let mut cur = bytes.to_vec();
    for _ in 0..2 {
        if cur.len() >= 2 && cur[0] == 0x1f && cur[1] == 0x8b {
            cur = bounded_gzip_decode(&cur, MAX_DECOMPRESSED_BYTES)?;
        } else {
            break;
        }
    }
    Ok(cur)
}

fn decode_maybe_json(v: Option<&Value>) -> Option<Value> {
    let val = v?;
    if let Some(s) = val.as_str() {
        serde_json::from_str(s).ok()
    } else {
        Some(val.clone())
    }
}

fn json_id(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub fn parse_segment(bytes: &[u8], room_id: &str) -> PrismResult<(Vec<DanmakuEvent>, bool)> {
    let raw = inflate_twice_if_gzip(bytes)?;
    let root: Value = serde_json::from_slice(&raw).map_err(|e| PrismError::Parse {
        platform: "baidulive".to_string(),
        message: format!("segment invalid json: {e}"),
    })?;
    let mut events = Vec::new();
    let mut ended = false;
    if let Some(items) = root.get("list").and_then(Value::as_array) {
        for item in items {
            let Some(msgs) = item.get("messages").and_then(Value::as_array) else {
                continue;
            };
            for outer in msgs {
                if outer.get("type").and_then(Value::as_i64).unwrap_or(0) != 0 {
                    continue;
                }
                let Some(content_obj) = decode_maybe_json(outer.get("content")) else {
                    continue;
                };
                let Some(inner) = decode_maybe_json(content_obj.get("text")) else {
                    continue;
                };
                let inner_rid = json_id(inner.get("room_id"));
                if !room_id.is_empty() && !inner_rid.is_empty() && inner_rid != room_id {
                    continue;
                }
                let ts = outer
                    .get("create_time")
                    .and_then(Value::as_u64)
                    .filter(|&s| s > 0)
                    .map(|s| s.saturating_mul(1000))
                    .unwrap_or_else(crate::protocol::wire::now_ms);
                match inner.get("type").and_then(Value::as_i64).unwrap_or(-1) {
                    0 => {
                        let mtype = json_id(inner.get("message_type"));
                        if matches!(mtype.as_str(), "1" | "2" | "4" | "5") {
                            continue;
                        }
                        let body = inner.get("message_body");
                        let text = if mtype == "3" {
                            body.and_then(|b| b.get("link"))
                                .and_then(|l| l.get("title"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                        } else {
                            inner
                                .get("content")
                                .and_then(Value::as_str)
                                .filter(|s| !s.trim().is_empty())
                                .or_else(|| {
                                    body.and_then(|b| b.get("txt"))
                                        .and_then(|t| t.get("word"))
                                        .and_then(Value::as_str)
                                })
                                .unwrap_or("")
                        }
                        .trim();
                        if text.is_empty() {
                            continue;
                        }
                        events.push(DanmakuEvent {
                            id: 0,
                            kind: DanmakuKind::Chat,
                            sender: inner
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim()
                                .to_string(),
                            text: text.to_string(),
                            color_rgb: 0xFF_FFFF,
                            repeat_count: 1,
                            timestamp_ms: ts,
                        });
                    }
                    102 => {
                        ended = true;
                        events.push(DanmakuEvent {
                            id: 0,
                            kind: DanmakuKind::System,
                            sender: String::new(),
                            text: "直播已结束".to_string(),
                            color_rgb: 0xFF_FFFF,
                            repeat_count: 1,
                            timestamp_ms: ts,
                        });
                    }
                    107 => {
                        let data = inner.get("data").unwrap_or(&Value::Null);
                        if json_id(data.get("service_type")) != "10024" {
                            continue;
                        }
                        let svc = data.get("service_info").unwrap_or(&Value::Null);
                        let Some(gobj) = decode_maybe_json(svc.get("content")) else {
                            continue;
                        };
                        let gname = gobj
                            .get("gift_name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        if gname.is_empty() {
                            continue;
                        }
                        let cnt = gobj
                            .get("gift_count")
                            .and_then(Value::as_u64)
                            .unwrap_or(1)
                            .max(1) as u32;
                        events.push(DanmakuEvent {
                            id: 0,
                            kind: DanmakuKind::Gift,
                            sender: svc
                                .get("user_name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim()
                                .to_string(),
                            text: format!("{gname} ×{cnt}"),
                            color_rgb: 0xFFD700,
                            repeat_count: cnt,
                            timestamp_ms: ts,
                        });
                    }
                    _ => {}
                }
            }
        }
    }
    Ok((events, ended))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_baidu_playlist_and_nested_segment() {
        let m3u = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:0\nseg1.json\n";
        let segs = parse_playlist(m3u, "https://liveshowstatic.baidu.com/chat/list.m3u8").unwrap();
        assert_eq!(segs.len(), 1);

        let body = r#"{"list":[{"messages":[{"type":0,"create_time":1700000000,"content":"{\"text\":\"{\\\"type\\\":0,\\\"room_id\\\":\\\"123\\\",\\\"message_type\\\":\\\"0\\\",\\\"name\\\":\\\"小王\\\",\\\"content\\\":\\\"大家好\\\"}\"}"}]}]}"#;
        let (evs, ended) = parse_segment(body.as_bytes(), "123").unwrap();
        assert!(!ended);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].sender, "小王");
        assert_eq!(evs[0].text, "大家好");
    }
}
