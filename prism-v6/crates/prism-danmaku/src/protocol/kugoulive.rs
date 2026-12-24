//! Kugou Live (Fanxing) MD5-signed dispatch + binary protobuf WebSocket codec.

use std::collections::BTreeMap;

use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};
use serde_json::Value;

use crate::protocol::wire::{
    bounded_gzip_decode, md5_hex, now_ms, ProtoMsg, ProtoWriter, MAX_DECOMPRESSED_BYTES,
};

pub const DISPATCH_HOST: &str = "fx1.service.kugou.com";
pub const DISPATCH_PATH: &str = "/socket_scheduler/pc/binary/v2/address.jsonp";
pub const SIGN_SALT: &str = "$_fan_xing_$";
pub const PAGE_VERSION: &str = "7.0.0";
pub const SOCKET_VERSION: i64 = 20240801;
pub const CLIENT_ID: i64 = 100;
pub const ROOM_TYPE: i64 = 102;
pub const APP_ID: i64 = 1010;
pub const PLATFORM_ID: i64 = 7;

pub const LOGIN_CMD: i32 = 201;
pub const RELOGIN_CMD: i32 = 2201;
pub const ACK_CMD: i32 = 211;
pub const STATUS_CMD: i32 = 901;
pub const CHAT_CMD: i32 = 501;
pub const GIFT_CMD: i32 = 601;
pub const OTHER_CHAT_CMD: i32 = 400305;
pub const HEARTBEAT_BYTES: &[u8] = &[100, 0, 1, 0];

#[derive(Debug, Clone)]
pub struct KugouGrant {
    pub endpoints: Vec<String>,
    pub token: String,
}

#[derive(Debug, Default)]
pub struct KugouFrame {
    pub events: Vec<DanmakuEvent>,
    pub joined: bool,
    pub session_id: Option<String>,
    pub refusal: Option<(i64, String)>,
    pub ack: Option<Vec<u8>>,
    pub heartbeat: bool,
}

pub fn sign_query(params: &BTreeMap<&str, String>) -> String {
    let joined: Vec<String> = params.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let raw = format!("{}{SIGN_SALT}", joined.join("&"));
    let digest = md5_hex(raw.as_bytes());
    digest[8..24].to_string()
}

pub fn dispatch_url(room_id: &str, client_ms: u64) -> String {
    let mut params = BTreeMap::new();
    params.insert("_p", "0".to_string());
    params.insert("_v", PAGE_VERSION.to_string());
    params.insert("at", ROOM_TYPE.to_string());
    params.insert("cid", CLIENT_ID.to_string());
    params.insert("clienttime", client_ms.to_string());
    params.insert("pv", SOCKET_VERSION.to_string());
    params.insert("rid", room_id.to_string());
    let sign = sign_query(&params);
    format!(
        "https://{DISPATCH_HOST}{DISPATCH_PATH}?_p=0&_v={PAGE_VERSION}&pv={SOCKET_VERSION}&rid={room_id}&clienttime={client_ms}&cid={CLIENT_ID}&at={ROOM_TYPE}&sign={sign}"
    )
}

pub fn parse_grant(body: &str) -> PrismResult<KugouGrant> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "kugoulive".to_string(),
        message: format!("dispatch invalid json: {e}"),
    })?;
    let code = root.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = root.get("msg").and_then(Value::as_str).unwrap_or("");
        return Err(PrismError::Parse {
            platform: "kugoulive".to_string(),
            message: format!("dispatch code={code} {msg}").trim().to_string(),
        });
    }
    let data = root
        .get("data")
        .and_then(Value::as_object)
        .ok_or_else(|| PrismError::Parse {
            platform: "kugoulive".to_string(),
            message: "dispatch missing data".to_string(),
        })?;
    let protocol = data
        .get("protocol")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("ws://");
    let mut endpoints = Vec::new();
    if let Some(addrs) = data.get("addrs").and_then(Value::as_array) {
        for addr in addrs {
            if let Some(host) = addr
                .get("host")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                let u = format!("{protocol}{host}");
                if (u.starts_with("wss://") || u.starts_with("ws://")) && !endpoints.contains(&u) {
                    endpoints.push(u);
                }
            }
        }
    }
    let token = data
        .get("soctoken")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 1024)
        .ok_or_else(|| PrismError::Parse {
            platform: "kugoulive".to_string(),
            message: "dispatch missing soctoken".to_string(),
        })?;
    if endpoints.is_empty() {
        return Err(PrismError::Parse {
            platform: "kugoulive".to_string(),
            message: "dispatch returned no chat addresses".to_string(),
        });
    }
    Ok(KugouGrant {
        endpoints,
        token: token.to_string(),
    })
}

pub fn encode_frame(command: i32, content: &[u8]) -> Vec<u8> {
    let mut env = ProtoWriter::new();
    env.write_bytes(7, content);
    let msg = env.into_bytes();
    let mut out = Vec::with_capacity(18 + msg.len());
    out.push(100);
    out.extend_from_slice(&3i16.to_be_bytes());
    out.push(1);
    out.extend_from_slice(&12i16.to_be_bytes());
    out.extend_from_slice(&command.to_be_bytes());
    out.extend_from_slice(&(msg.len() as i32).to_be_bytes());
    out.extend_from_slice(&[0u8; 4]);
    out.extend_from_slice(&msg);
    out
}

pub fn login_frame(
    room_id: &str,
    token: &str,
    sid: &str,
    device_no: &str,
    session_id: &str,
    again: bool,
) -> Vec<u8> {
    let cmd = if again { RELOGIN_CMD } else { LOGIN_CMD };
    let rnum = room_id.trim().parse::<u64>().unwrap_or(0);
    let mut pw = ProtoWriter::new();
    pw.write_varint(1, cmd as u64);
    pw.write_varint(2, rnum);
    pw.write_varint(3, 0);
    pw.write_string(4, "");
    pw.write_varint(6, APP_ID as u64);
    pw.write_varint(7, PLATFORM_ID as u64);
    pw.write_string(10, device_no);
    pw.write_varint(12, SOCKET_VERSION as u64);
    pw.write_varint(13, 0);
    pw.write_varint(14, CLIENT_ID as u64);
    pw.write_string(15, token);
    pw.write_string(18, sid);
    pw.write_string(23, session_id);
    pw.write_varint(29, 0);
    pw.write_string(38, "-");
    encode_frame(cmd, &pw.into_bytes())
}

pub fn ack_frame(room_id: &str, offset: &str, msg_id: &str, repeat: u64) -> Vec<u8> {
    let rnum = room_id.trim().parse::<u64>().unwrap_or(0);
    let mut pw = ProtoWriter::new();
    pw.write_varint(1, ACK_CMD as u64);
    pw.write_varint(2, rnum);
    pw.write_varint(3, 0);
    pw.write_string(4, offset);
    pw.write_string(5, msg_id);
    pw.write_varint(6, repeat);
    encode_frame(ACK_CMD, &pw.into_bytes())
}

fn clean_text(raw: &str) -> String {
    raw.chars()
        .filter(|&c| !('\u{2027}'..='\u{202e}').contains(&c))
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn decode_frame(bytes: &[u8], room_id: &str) -> KugouFrame {
    if bytes.len() >= 4 && bytes[3] == 0 {
        return KugouFrame {
            heartbeat: true,
            ..KugouFrame::default()
        };
    }
    if bytes.len() < 10 {
        return KugouFrame::default();
    }
    let header_len = i16::from_be_bytes([bytes[4], bytes[5]]);
    let start = 6isize + isize::from(header_len);
    if start < 10 || (start as usize) > bytes.len() {
        return KugouFrame::default();
    }
    let cmd = i32::from_be_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]);
    let Ok(env) = ProtoMsg::decode(&bytes[start as usize..]) else {
        return KugouFrame::default();
    };
    let raw_content = env.bytes(7).unwrap_or(&[]);
    let content = match env.uint(5).unwrap_or(0) {
        1 => match bounded_gzip_decode(raw_content, MAX_DECOMPRESSED_BYTES) {
            Ok(d) => d,
            Err(_) => return KugouFrame::default(),
        },
        0 => raw_content.to_vec(),
        _ => return KugouFrame::default(),
    };
    let codec = env.uint(6).unwrap_or(0);
    let need_ack = env.uint(2).unwrap_or(0) == 1;
    let rpt = env.uint(3).unwrap_or(0);
    let msg_id = env.string(4).unwrap_or_default();
    let offset = env.string(1).unwrap_or_default();

    if codec == 1 {
        let Ok(inner) = ProtoMsg::decode(&content) else {
            return KugouFrame::default();
        };
        match cmd {
            STATUS_CMD => {
                if inner.uint(2).unwrap_or(0) != 1 {
                    return KugouFrame::default();
                }
                if inner.uint(4).unwrap_or(0) == 1 {
                    let socsid = inner.string(7).filter(|s| !s.is_empty());
                    KugouFrame {
                        joined: true,
                        session_id: socsid,
                        ..KugouFrame::default()
                    }
                } else {
                    let eno = inner.uint(5).unwrap_or(0) as i64;
                    let msg = inner.string(6).unwrap_or_default();
                    KugouFrame {
                        refusal: Some((eno, msg)),
                        ..KugouFrame::default()
                    }
                }
            }
            CHAT_CMD | OTHER_CHAT_CMD => {
                if inner.uint(4).unwrap_or(0) != 0 {
                    return KugouFrame::default();
                }
                let msg_room = inner.uint(3).unwrap_or(0);
                if !room_id.is_empty() && msg_room != 0 && msg_room.to_string() != room_id {
                    return KugouFrame::default();
                }
                if inner.uint(16).unwrap_or(0) != 1 {
                    return KugouFrame::default();
                }
                let Some(chat) = inner.message(2) else {
                    return KugouFrame::default();
                };
                let text = clean_text(&chat.string(1).unwrap_or_default());
                if text.is_empty() {
                    return KugouFrame::default();
                }
                let sender = clean_text(&chat.string(4).unwrap_or_default());
                let raw_ts = inner.uint(11).unwrap_or(0);
                let ts = if raw_ts > 100_000_000_000 {
                    raw_ts
                } else if raw_ts > 0 {
                    raw_ts.saturating_mul(1000)
                } else {
                    now_ms()
                };
                KugouFrame {
                    events: vec![DanmakuEvent {
                        id: 0,
                        kind: DanmakuKind::Chat,
                        sender,
                        text,
                        color_rgb: 0xFF_FFFF,
                        repeat_count: 1,
                        timestamp_ms: ts,
                    }],
                    ..KugouFrame::default()
                }
            }
            GIFT_CMD => {
                let mut events = Vec::new();
                if inner.uint(16).unwrap_or(0) == 1 {
                    if let Some(gift) = inner.message(2) {
                        let gid = gift.uint(2).unwrap_or(0);
                        if gid > 0 {
                            let gname = clean_text(&gift.string(3).unwrap_or_default());
                            let num = gift.uint(4).unwrap_or(1).max(1) as u32;
                            let sender = clean_text(&gift.string(15).unwrap_or_default());
                            events.push(DanmakuEvent {
                                id: 0,
                                kind: DanmakuKind::Gift,
                                sender,
                                text: format!("{gname} ×{num}"),
                                color_rgb: 0xFFD700,
                                repeat_count: num,
                                timestamp_ms: now_ms(),
                            });
                        }
                    }
                }
                let ack = if need_ack {
                    Some(ack_frame(room_id, &offset, &msg_id, rpt))
                } else {
                    None
                };
                KugouFrame {
                    events,
                    ack,
                    ..KugouFrame::default()
                }
            }
            _ => KugouFrame::default(),
        }
    } else {
        KugouFrame::default()
    }
}

pub fn decode_events(packet: &[u8]) -> Vec<DanmakuEvent> {
    decode_frame(packet, "").events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_dispatch_and_decodes_kugou_chat_frame() {
        let u = dispatch_url("123456", 1_700_000_000_000);
        assert!(u.contains("sign="));
        assert!(u.contains("rid=123456"));

        let mut chat = ProtoWriter::new();
        chat.write_string(1, "好听好听");
        chat.write_string(4, "听众A");
        let mut content = ProtoWriter::new();
        content.write_bytes(2, &chat.into_bytes());
        content.write_varint(3, 123456);
        content.write_varint(16, 1);
        let mut env = ProtoWriter::new();
        env.write_varint(6, 1);
        env.write_bytes(7, &content.into_bytes());
        let env_bytes = env.into_bytes();

        let mut pkt = Vec::new();
        pkt.push(100);
        pkt.extend_from_slice(&3i16.to_be_bytes());
        pkt.push(1);
        pkt.extend_from_slice(&20i16.to_be_bytes());
        pkt.extend_from_slice(&CHAT_CMD.to_be_bytes());
        pkt.extend_from_slice(&(env_bytes.len() as i32).to_be_bytes());
        pkt.extend_from_slice(&[0u8; 12]);
        pkt.extend_from_slice(&env_bytes);

        let decoded = decode_frame(&pkt, "123456");
        assert_eq!(decoded.events.len(), 1);
        assert_eq!(decoded.events[0].sender, "听众A");
        assert_eq!(decoded.events[0].text, "好听好听");
    }
}
