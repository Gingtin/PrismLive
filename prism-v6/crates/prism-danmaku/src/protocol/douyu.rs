//! Douyu STT binary framing codec (Little-Endian header + STT key/value unescaping).

use std::collections::HashMap;

use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};

pub const MSG_TYPE_CLIENT_TO_SERVER: u16 = 689;
pub const MSG_TYPE_SERVER_TO_CLIENT: u16 = 690;

pub fn stt_escape(input: &str) -> String {
    input.replace('@', "@A").replace('/', "@S")
}

pub fn stt_unescape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(c) = chars.next() {
        if c == '@' {
            match chars.next() {
                Some('A') => out.push('@'),
                Some('S') => out.push('/'),
                Some(other) => {
                    out.push('@');
                    out.push(other);
                }
                None => out.push('@'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn parse_stt_map(payload: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in payload.split('/') {
        if let Some((k, v)) = pair.split_once("@=") {
            if !k.is_empty() {
                map.insert(stt_unescape(k), stt_unescape(v));
            }
        }
    }
    map
}

/// Encodes a Douyu STT payload into a framed Little-Endian packet.
pub fn encode_stt_packet(stt_payload: &str) -> Vec<u8> {
    // body = len2(4) + msg_type(2) + reserved(2) + payload + '\0'
    let payload_bytes = stt_payload.as_bytes();
    let frame_len = u32::try_from(4usize + 2 + 2 + payload_bytes.len() + 1).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(4 + frame_len as usize);
    out.extend_from_slice(&frame_len.to_le_bytes());
    out.extend_from_slice(&frame_len.to_le_bytes());
    out.extend_from_slice(&MSG_TYPE_CLIENT_TO_SERVER.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(payload_bytes);
    out.push(0u8);
    out
}

pub fn encode_login_req(room_id: &str) -> Vec<u8> {
    encode_stt_packet(&format!("type@=loginreq/roomid@={}/", stt_escape(room_id)))
}

pub fn encode_join_group(room_id: &str) -> Vec<u8> {
    encode_stt_packet(&format!(
        "type@=joingroup/rid@={}/gid@=-9999/",
        stt_escape(room_id)
    ))
}

pub fn encode_heartbeat() -> Vec<u8> {
    encode_stt_packet("type@=mrkl/")
}

/// Decodes one or more concatenated Douyu binary STT frames into normalized `DanmakuEvent`s.
pub fn decode_frames(data: &[u8]) -> PrismResult<Vec<DanmakuEvent>> {
    let mut out = Vec::new();
    let mut offset = 0usize;

    while offset < data.len() {
        let remaining = data.len() - offset;
        if remaining < 12 {
            return Err(PrismError::Parse {
                platform: "douyu".to_string(),
                message: format!("truncated douyu header ({remaining} bytes)"),
            });
        }
        let slice = &data[offset..];
        let body_len = u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]) as usize;
        let total_len = match body_len.checked_add(4) {
            Some(v) if body_len >= 8 && v <= remaining => v,
            _ => {
                return Err(PrismError::Parse {
                    platform: "douyu".to_string(),
                    message: format!(
                        "invalid douyu frame length: body_len={body_len}, remaining={remaining}"
                    ),
                });
            }
        };

        let payload_bytes = &slice[12..total_len];
        offset += total_len;

        let trimmed = payload_bytes.strip_suffix(&[0]).unwrap_or(payload_bytes);
        let payload_str = String::from_utf8_lossy(trimmed);
        let map = parse_stt_map(&payload_str);

        if let Some(ev) = map_stt_to_event(&map) {
            out.push(ev);
        }
    }

    Ok(out)
}

fn map_stt_to_event(map: &HashMap<String, String>) -> Option<DanmakuEvent> {
    let msg_type = map.get("type")?.as_str();
    match msg_type {
        "chatmsg" => {
            let text = map.get("txt")?.clone();
            let sender = map.get("nn").cloned().unwrap_or_else(|| "水友".to_string());
            let ts = map
                .get("cst")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let color_rgb = match map.get("col").map(String::as_str) {
                Some("1") => 0xFF0000,
                Some("2") => 0x1E87F0,
                Some("3") => 0x7AC84B,
                Some("4") => 0xFF7F00,
                Some("5") => 0x9B39F4,
                Some("6") => 0xFF69B4,
                _ => 0xFFFFFF,
            };
            Some(DanmakuEvent {
                id: ts,
                kind: DanmakuKind::Chat,
                sender,
                text,
                color_rgb,
                repeat_count: 1,
                timestamp_ms: ts,
            })
        }
        "dgb" => {
            let sender = map.get("nn").cloned().unwrap_or_else(|| "水友".to_string());
            let gfid = map.get("gfid").map(String::as_str).unwrap_or("gift");
            let count = map
                .get("gfcnt")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(1);
            Some(DanmakuEvent {
                id: 0,
                kind: DanmakuKind::Gift,
                sender,
                text: format!("赠送礼物 #{gfid} ×{count}"),
                color_rgb: 0xFFD700,
                repeat_count: count,
                timestamp_ms: 0,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_stt_escaping_and_decodes_chatmsg_frame() {
        let raw = "hello/world@douyu";
        assert_eq!(stt_unescape(&stt_escape(raw)), raw);

        let stt =
            "type@=chatmsg/nn@=露营老王/txt@=川西风景真美@S太治愈了/col@=3/cst@=1700000005000/";
        let mut frame = encode_stt_packet(stt);
        // Server frames carry MSG_TYPE_SERVER_TO_CLIENT (690) at bytes 8..10
        frame[8..10].copy_from_slice(&MSG_TYPE_SERVER_TO_CLIENT.to_le_bytes());

        let events = decode_frames(&frame).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, DanmakuKind::Chat);
        assert_eq!(events[0].sender, "露营老王");
        assert_eq!(events[0].text, "川西风景真美/太治愈了");
        assert_eq!(events[0].color_rgb, 0x7AC84B);
    }

    #[test]
    fn rejects_malformed_douyu_frame_without_panic() {
        assert!(decode_frames(&[1, 2, 3]).is_err());
        // 0xFFFFFFFF body_len must never overflow 4 + body_len
        assert!(decode_frames(&[0xFF; 16]).is_err());
        // body_len < 8 must be rejected
        assert!(decode_frames(&[0x04, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0]).is_err());
    }
}
