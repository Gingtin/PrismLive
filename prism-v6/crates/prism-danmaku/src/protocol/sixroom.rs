//! Six Rooms (`v.6.cn`) guest WebSocket danmaku codec (`\r\n` key=value + custom Base64 raw DEFLATE).

use std::collections::BTreeMap;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};
use serde_json::Value;

use crate::protocol::wire::{
    bounded_raw_deflate_decode, decode_entities, now_ms, random_bytes, MAX_DECOMPRESSED_BYTES,
};

pub const SERVERS_URL: &str = "https://v.6.cn/room/getChat.php";
pub const HEARTBEAT_FRAME: &str = "command=sendmessage\r\ncontent=y8vPLwAA\r\n";
const FLY_SCREEN_PRICE: i64 = 1000;
const FOLLOW_FLY_PRICE: i64 = 2000;
const MAX_DEPTH: usize = 4;

#[derive(Debug, Default)]
pub struct SixRoomFrame {
    pub events: Vec<DanmakuEvent>,
    pub joined: bool,
    pub login_failed: bool,
    pub refusal: Option<String>,
}

pub fn guest_id() -> u64 {
    let b = random_bytes::<4>(b"sixroom-guest");
    let v = u32::from_le_bytes(b) as u64;
    1_800_000_000 + (v % 100_000_000)
}

pub fn login_frame(guest_id: u64, user_id: &str) -> String {
    format!("command=login\r\nuid={guest_id}\r\nencpass=\r\nroomid={user_id}\r\n")
}

pub fn parse_chat_servers(body: &str) -> PrismResult<Vec<String>> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "sixroom".to_string(),
        message: format!("getChat.php invalid json: {e}"),
    })?;
    let mut out = Vec::new();
    if let Some(list) = root.get("websock").and_then(Value::as_array) {
        for entry in list {
            let Some(raw) = entry.as_str().map(str::trim) else {
                continue;
            };
            let Some((host, port_str)) = raw.rsplit_once(':') else {
                continue;
            };
            let host_lower = host.to_ascii_lowercase();
            if !(host_lower == "6rooms.com" || host_lower.ends_with(".6rooms.com")) {
                continue;
            }
            let Ok(port) = port_str.parse::<u16>() else {
                continue;
            };
            if port == 0 {
                continue;
            }
            let url = format!("wss://{host_lower}:{port}");
            if !out.contains(&url) {
                out.push(url);
            }
        }
    }
    if out.is_empty() {
        return Err(PrismError::Parse {
            platform: "sixroom".to_string(),
            message: "getChat.php answered no chat server".to_string(),
        });
    }
    Ok(out)
}

fn parse_fields(frame: &str) -> BTreeMap<&str, &str> {
    let mut map = BTreeMap::new();
    for line in frame.split("\r\n") {
        if let Some((k, v)) = line.split_once('=') {
            if !k.is_empty() {
                map.insert(k, v);
            }
        }
    }
    map
}

pub fn decode_payload(content: &str, deflated: bool) -> PrismResult<String> {
    let mut normalized = String::with_capacity(content.len());
    for ch in content.trim().chars() {
        normalized.push(match ch {
            '(' => '+',
            ')' => '/',
            '@' => '=',
            other => other,
        });
    }
    while !normalized.len().is_multiple_of(4) {
        normalized.push('=');
    }
    let bytes = BASE64
        .decode(normalized.as_bytes())
        .map_err(|e| PrismError::Parse {
            platform: "sixroom".to_string(),
            message: format!("sixroom base64 failed: {e}"),
        })?;
    let plain = if deflated {
        bounded_raw_deflate_decode(&bytes, MAX_DECOMPRESSED_BYTES)?
    } else {
        bytes
    };
    Ok(String::from_utf8_lossy(&plain).into_owned())
}

fn is_stopping_flag(flag: &str) -> bool {
    matches!(
        flag,
        "101"
            | "102"
            | "103"
            | "104"
            | "109"
            | "110"
            | "111"
            | "112"
            | "113"
            | "114"
            | "204"
            | "305"
            | "306"
    )
}

fn scalar_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn json_i64(v: Option<&Value>) -> Option<i64> {
    let val = v?;
    val.as_i64()
        .or_else(|| val.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| val.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn shown_to_guests(obj: &serde_json::Map<String, Value>) -> bool {
    if let Some(cli) = obj.get("cli") {
        let truthy = match cli {
            Value::Null | Value::Bool(false) => false,
            Value::String(s) => !s.is_empty(),
            Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
            _ => true,
        };
        let mask = match cli {
            Value::Bool(true) => 1i64,
            Value::Number(n) => n
                .as_i64()
                .or_else(|| n.as_f64().map(|f| f as i64))
                .unwrap_or(0),
            Value::String(s) => s.trim().parse::<f64>().map(|f| f as i64).unwrap_or(0),
            _ => 0,
        };
        if truthy && (mask & 1) == 0 {
            return false;
        }
    }
    if obj.contains_key("newLimitLevel") && json_i64(obj.get("newLimitLevel")) != Some(-1) {
        return false;
    }
    if let Some(star) = json_i64(obj.get("starLimitLevel")) {
        if star != -1 {
            return false;
        }
    }
    true
}

fn decode_html_text(v: Option<&Value>) -> String {
    let raw = scalar_text(v);
    if raw.is_empty() {
        return String::new();
    }
    decode_entities(&raw.replace("&amp;", "&"))
        .trim()
        .to_string()
}

fn parse_ts(v: Option<&Value>) -> u64 {
    json_i64(v)
        .filter(|&s| s > 0)
        .map(|s| (s as u64).saturating_mul(1000))
        .unwrap_or_else(now_ms)
}

fn parse_chat(obj: &serde_json::Map<String, Value>) -> Option<DanmakuEvent> {
    let name = scalar_text(obj.get("from"));
    if name.is_empty() && json_i64(obj.get("supremeMystery")) != Some(1) {
        return None;
    }
    let has_pic = obj
        .get("picEmoji")
        .and_then(Value::as_object)
        .is_some_and(|p| !scalar_text(p.get("pic")).is_empty());
    let text = if has_pic {
        "[AI表情]".to_string()
    } else {
        decode_html_text(obj.get("content"))
    };
    if text.is_empty() {
        return None;
    }
    Some(DanmakuEvent {
        id: 0,
        kind: DanmakuKind::Chat,
        sender: name,
        text,
        color_rgb: 0xFF_FFFF,
        repeat_count: 1,
        timestamp_ms: parse_ts(obj.get("tm")),
    })
}

fn parse_fly(obj: &serde_json::Map<String, Value>) -> Option<DanmakuEvent> {
    let text = decode_html_text(obj.get("content"));
    if text.is_empty() {
        return None;
    }
    Some(DanmakuEvent {
        id: 0,
        kind: DanmakuKind::SuperChat,
        sender: scalar_text(obj.get("from")),
        text: format!("{text} ({FLY_SCREEN_PRICE}六币)"),
        color_rgb: 0xFFD700,
        repeat_count: 1,
        timestamp_ms: parse_ts(obj.get("tm")),
    })
}

fn parse_gift(obj: &serde_json::Map<String, Value>) -> Option<DanmakuEvent> {
    let fid = scalar_text(obj.get("fid"));
    if fid.is_empty() || fid == "0" {
        return None;
    }
    let content = obj.get("content")?.as_object()?;
    let item = scalar_text(content.get("item"));
    if item.is_empty() || item == "0" || item == "106" || item == "1516" {
        return None;
    }
    let count = json_i64(content.get("num")).unwrap_or(1).max(1) as u32;
    let name = decode_html_text(content.get("itemName"));
    let gname = if name.is_empty() {
        format!("Gift #{item}")
    } else {
        name
    };
    Some(DanmakuEvent {
        id: 0,
        kind: DanmakuKind::Gift,
        sender: scalar_text(obj.get("from")),
        text: format!("{gname} ×{count}"),
        color_rgb: 0xFFD700,
        repeat_count: count,
        timestamp_ms: parse_ts(obj.get("tm")),
    })
}

fn parse_follow_fly(obj: &serde_json::Map<String, Value>) -> Option<DanmakuEvent> {
    let content = obj.get("content")?.as_object()?;
    if scalar_text(content.get("type")) != "1" {
        return None;
    }
    let text = decode_html_text(content.get("msg"));
    if text.is_empty() {
        return None;
    }
    Some(DanmakuEvent {
        id: 0,
        kind: DanmakuKind::SuperChat,
        sender: scalar_text(content.get("alias")),
        text: format!("{text} ({FOLLOW_FLY_PRICE}六币)"),
        color_rgb: 0xFFD700,
        repeat_count: 1,
        timestamp_ms: parse_ts(obj.get("tm")),
    })
}

fn collect_messages(val: Option<&Value>, depth: usize, out: &mut Vec<DanmakuEvent>) {
    let Some(obj) = val.and_then(Value::as_object) else {
        return;
    };
    if !shown_to_guests(obj) {
        return;
    }
    match scalar_text(obj.get("typeID")).as_str() {
        "101" => {
            if let Some(ev) = parse_chat(obj) {
                out.push(ev);
            }
        }
        "108" => {
            if let Some(ev) = parse_fly(obj) {
                out.push(ev);
            }
        }
        "201" => {
            if let Some(ev) = parse_gift(obj) {
                out.push(ev);
            }
        }
        "324" => {
            if let Some(ev) = parse_follow_fly(obj) {
                out.push(ev);
            }
        }
        "110" => {
            if let Some(arr) = obj.get("content").and_then(Value::as_array) {
                for entry in arr {
                    if let Some(eobj) = entry.as_object() {
                        if let Some(ev) = parse_chat(eobj) {
                            out.push(ev);
                        }
                    }
                }
            }
        }
        "1413" if depth < MAX_DEPTH => {
            if let Some(arr) = obj.get("content").and_then(Value::as_array) {
                for entry in arr {
                    collect_messages(Some(entry), depth + 1, out);
                }
            }
        }
        _ => {}
    }
}

pub fn decode_frame(text: &str) -> SixRoomFrame {
    let fields = parse_fields(text);
    let Some(&content) = fields.get("content") else {
        return SixRoomFrame::default();
    };
    match fields.get("command").copied().unwrap_or("") {
        "result" => match content.trim() {
            "login.success" => SixRoomFrame {
                joined: true,
                ..SixRoomFrame::default()
            },
            "login.failed" => SixRoomFrame {
                login_failed: true,
                ..SixRoomFrame::default()
            },
            _ => SixRoomFrame::default(),
        },
        "receivemessage" => {
            let deflated = fields.get("enc").copied() == Some("yes");
            let Ok(json_str) = decode_payload(content, deflated) else {
                return SixRoomFrame::default();
            };
            let Ok(root) = serde_json::from_str::<Value>(&json_str) else {
                return SixRoomFrame::default();
            };
            let flag = scalar_text(root.get("flag"));
            if flag == "001" {
                let mut events = Vec::new();
                collect_messages(root.get("content"), 0, &mut events);
                SixRoomFrame {
                    events,
                    ..SixRoomFrame::default()
                }
            } else if is_stopping_flag(&flag) {
                let said = scalar_text(root.get("content"));
                let refusal = if said.is_empty() {
                    format!("flag {flag}")
                } else {
                    format!("flag {flag}: {said}")
                };
                SixRoomFrame {
                    refusal: Some(refusal),
                    ..SixRoomFrame::default()
                }
            } else {
                SixRoomFrame::default()
            }
        }
        _ => SixRoomFrame::default(),
    }
}

pub fn decode_events(packet: &[u8]) -> Vec<DanmakuEvent> {
    decode_frame(&String::from_utf8_lossy(packet)).events
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::DeflateEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn decodes_sixroom_deflated_chat_and_fly() {
        let servers =
            parse_chat_servers(r#"{"websock":["c1.6rooms.com:1234","bad.example:80"]}"#).unwrap();
        assert_eq!(servers, vec!["wss://c1.6rooms.com:1234"]);

        let json_msg = r#"{"flag":"001","content":{"typeID":"1413","content":[{"typeID":"101","from":"小红","fid":"11","content":"&lt;hi&gt;","tm":1700000000},{"typeID":"108","from":"VIP","fid":"22","content":"飞屏测试"}]}}"#;
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(json_msg.as_bytes()).unwrap();
        let compressed = enc.finish().unwrap();
        let custom_b64 = BASE64
            .encode(compressed)
            .replace('+', "(")
            .replace('/', ")")
            .replace('=', "@");
        let frame = format!("100\r\ncommand=receivemessage\r\nenc=yes\r\ncontent={custom_b64}\r\n");
        let parsed = decode_frame(&frame);
        assert_eq!(parsed.events.len(), 2);
        assert_eq!(parsed.events[0].text, "<hi>");
        assert_eq!(parsed.events[1].kind, DanmakuKind::SuperChat);
    }
}
