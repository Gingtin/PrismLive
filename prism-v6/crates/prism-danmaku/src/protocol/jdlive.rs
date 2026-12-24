//! JD Live guest `liveauth` (AES-128-CBC) + WebSocket danmaku codec (`lives.jd.com`).

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};
use serde_json::{json, Value};

use crate::protocol::wire::{aes128_cbc_encrypt, now_ms, random_bytes};

pub const AUTH_URL: &str = "https://api.m.jd.com/api";
pub const APP_ID: &str = "jd.mall";
pub const SECRET_KEY: &[u8; 16] = b"RYm2dMPMWD9AxYFk";
pub const IV: &[u8; 16] = b"0102030405060708";
pub const LOGIN_TYPE: &str = "2";
pub const ORIGIN: i64 = -100;
pub const ANCHOR_NAME: &str = "主播";

#[derive(Debug, Clone)]
pub struct JdLiveChatAuth {
    pub socket_url: String,
    pub mask_key: Option<String>,
}

#[derive(Debug, Default)]
pub struct JdLiveFrame {
    pub events: Vec<DanmakuEvent>,
    pub ended: bool,
}

fn percent_encode_form(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
        }
    }
    out
}

pub fn build_auth_form(live_id: &str, timestamp_ms: u64, nonce: &str) -> PrismResult<String> {
    let content = json!({
        "appId": APP_ID,
        "secretKey": std::str::from_utf8(SECRET_KEY).unwrap_or("RYm2dMPMWD9AxYFk"),
        "groupId": live_id,
        "clientType": "m",
        "timestamp": timestamp_ms,
        "origin": ORIGIN,
        "encryptPin": true,
        "random": nonce,
    })
    .to_string();
    let cipher = aes128_cbc_encrypt(content.as_bytes(), SECRET_KEY, IV)?;
    let encrypted = BASE64.encode(&cipher);
    let body_json = json!({
        "appId": APP_ID,
        "content": encrypted,
    })
    .to_string();
    let fields = [
        ("loginType", LOGIN_TYPE),
        ("appid", "h5-live"),
        ("functionId", "liveauth"),
        ("body", body_json.as_str()),
    ];
    let ts_str = timestamp_ms.to_string();
    let mut parts: Vec<String> = fields
        .iter()
        .map(|(k, v)| format!("{}={}", percent_encode_form(k), percent_encode_form(v)))
        .collect();
    parts.push(format!("t={}", percent_encode_form(&ts_str)));
    Ok(parts.join("&"))
}

pub fn random_nonce() -> String {
    let bytes = random_bytes::<6>(b"jdlive-nonce");
    let mut out = String::with_capacity(6);
    for b in bytes {
        out.push((b'0' + (b % 10)) as char);
    }
    out
}

pub fn redact_token(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find("token=") {
        out.push_str(&rest[..pos + 6]);
        let after = &rest[pos + 6..];
        let end = after
            .find(|c: char| c == '&' || c == '#' || c.is_whitespace() || c == '\'' || c == '"')
            .unwrap_or(after.len());
        out.push_str("...");
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

fn is_jd_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    lower == "jd.com" || lower.ends_with(".jd.com")
}

pub fn parse_auth_response(body: &str) -> PrismResult<JdLiveChatAuth> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "jdlive".to_string(),
        message: format!("liveauth invalid json: {e}"),
    })?;
    let code = root.get("code").and_then(Value::as_i64);
    let data = root.get("data").and_then(Value::as_object);
    if code != Some(0) {
        let msg = root.get("msg").and_then(Value::as_str).unwrap_or("");
        let err = data
            .and_then(|d| d.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("");
        return Err(PrismError::Parse {
            platform: "jdlive".to_string(),
            message: format!("liveauth refused: code={code:?} {msg} {err}")
                .trim()
                .to_string(),
        });
    }
    let Some(data) = data else {
        return Err(PrismError::Parse {
            platform: "jdlive".to_string(),
            message: "liveauth missing data".to_string(),
        });
    };
    let live_url = data
        .get("liveUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let token = data
        .get("token")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let parsed = url::Url::parse(live_url).map_err(|_| PrismError::Parse {
        platform: "jdlive".to_string(),
        message: "liveauth answered invalid liveUrl".to_string(),
    })?;
    let host = parsed.host_str().unwrap_or("");
    if parsed.scheme() != "wss"
        || !is_jd_host(host)
        || !parsed.username().is_empty()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || token.is_empty()
        || token
            .chars()
            .any(|c| c.is_whitespace() || c == '&' || c == '#')
    {
        return Err(PrismError::Parse {
            platform: "jdlive".to_string(),
            message: "liveauth answered rejected socket or token".to_string(),
        });
    }
    let mut socket = parsed;
    if socket.path().is_empty() {
        socket.set_path("/");
    }
    socket.set_query(Some(&format!("token={token}")));
    let mask_key = data
        .get("msgMaskKey")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    Ok(JdLiveChatAuth {
        socket_url: socket.to_string(),
        mask_key,
    })
}

fn same_group(v: Option<&Value>, live_id: &str) -> bool {
    if live_id.is_empty() {
        return true;
    }
    match v {
        None | Some(Value::Null) => true,
        Some(Value::Number(n)) => n.to_string() == live_id,
        Some(Value::String(s)) => s.trim() == live_id,
        _ => false,
    }
}

pub fn decode_text(text: &str, live_id: &str) -> JdLiveFrame {
    if text.len() > 512 * 1024 {
        return JdLiveFrame::default();
    }
    let Ok(root) = serde_json::from_str::<Value>(text) else {
        return JdLiveFrame::default();
    };
    let Some(body) = root.get("body").and_then(Value::as_object) else {
        return JdLiveFrame::default();
    };
    if !same_group(body.get("groupid"), live_id) {
        return JdLiveFrame::default();
    }
    match root.get("type").and_then(Value::as_str).unwrap_or("") {
        "chat_group_message" => {
            let btype = body.get("type").and_then(Value::as_str).unwrap_or("");
            if btype == "stop_live_broadcast" {
                return JdLiveFrame {
                    events: vec![DanmakuEvent {
                        id: 0,
                        kind: DanmakuKind::System,
                        sender: String::new(),
                        text: "直播已结束".to_string(),
                        color_rgb: 0xFF_FFFF,
                        repeat_count: 1,
                        timestamp_ms: now_ms(),
                    }],
                    ended: true,
                };
            }
            let sender = match btype {
                "viewer_send_message" => body
                    .get("nickName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                "anchor_send_message" => ANCHOR_NAME.to_string(),
                _ => return JdLiveFrame::default(),
            };
            let content = body
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if content.is_empty() {
                return JdLiveFrame::default();
            }
            let ts = root
                .get("datetime")
                .and_then(Value::as_u64)
                .filter(|&t| t > 0)
                .unwrap_or_else(now_ms);
            JdLiveFrame {
                events: vec![DanmakuEvent {
                    id: 0,
                    kind: DanmakuKind::Chat,
                    sender,
                    text: content.to_string(),
                    color_rgb: 0xFF_FFFF,
                    repeat_count: 1,
                    timestamp_ms: ts,
                }],
                ended: false,
            }
        }
        _ => JdLiveFrame::default(),
    }
}

pub fn decode_binary(bytes: &[u8], live_id: &str, mask_key: Option<&str>) -> JdLiveFrame {
    let key = mask_key.map(str::as_bytes).filter(|k| !k.is_empty());
    let plain: Vec<u8> = match key {
        Some(k) => bytes
            .iter()
            .enumerate()
            .map(|(i, &b)| b ^ k[i % k.len()])
            .collect(),
        None => bytes.to_vec(),
    };
    let Ok(text) = std::str::from_utf8(&plain) else {
        return JdLiveFrame::default();
    };
    decode_text(text, live_id)
}

pub fn decode_events(packet: &[u8]) -> Vec<DanmakuEvent> {
    decode_binary(packet, "", None).events
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::wire::aes128_cbc_decrypt;

    #[test]
    fn builds_valid_aes_liveauth_and_decodes_masked_chat() {
        let form = build_auth_form("123456", 1_700_000_000_000, "012345").unwrap();
        assert!(form.contains("functionId=liveauth"));
        assert!(form.contains("t=1700000000000"));
        let key = SECRET_KEY;
        let sample = aes128_cbc_encrypt(br#"{"groupId":"123"}"#, key, IV).unwrap();
        assert_eq!(
            aes128_cbc_decrypt(&sample, key, IV).unwrap(),
            br#"{"groupId":"123"}"#
        );

        let auth = parse_auth_response(
            r#"{"code":0,"data":{"liveUrl":"wss://wschat.jd.com/sub","token":"abc_123","msgMaskKey":"k1"}}"#,
        )
        .unwrap();
        assert_eq!(auth.socket_url, "wss://wschat.jd.com/sub?token=abc_123");
        assert_eq!(auth.mask_key.as_deref(), Some("k1"));
        let root_auth = parse_auth_response(
            r#"{"code":0,"data":{"liveUrl":"wss://live-ws4.jd.com","token":"tok1"}}"#,
        )
        .unwrap();
        assert_eq!(root_auth.socket_url, "wss://live-ws4.jd.com/?token=tok1");
        assert_eq!(
            redact_token(&auth.socket_url),
            "wss://wschat.jd.com/sub?token=..."
        );

        let raw = r#"{"type":"chat_group_message","datetime":1700000001000,"body":{"groupid":"123","type":"viewer_send_message","nickName":"JDUser","content":"不错不错"}}"#;
        let masked: Vec<u8> = raw
            .bytes()
            .enumerate()
            .map(|(i, b)| b ^ b"k1"[i % 2])
            .collect();
        let frame = decode_binary(&masked, "123", Some("k1"));
        assert!(!frame.ended);
        assert_eq!(frame.events.len(), 1);
        assert_eq!(frame.events[0].sender, "JDUser");
        assert_eq!(frame.events[0].text, "不错不错");

        let end = decode_text(
            r#"{"type":"chat_group_message","body":{"groupid":123,"type":"stop_live_broadcast"}}"#,
            "123",
        );
        assert!(end.ended);
    }
}
