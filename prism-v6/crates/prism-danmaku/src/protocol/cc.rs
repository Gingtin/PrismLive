//! NetEase CC Live binary MessagePack WebSocket codec (`wss://weblink.cc.163.com/`).

use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};
use serde_json::Value;

use crate::protocol::wire::{bounded_zlib_decode, now_ms, MsgPack};

pub const ENDPOINT: &str = "wss://weblink.cc.163.com/";
pub const MAX_INFLATED_BYTES: usize = 1024 * 1024;
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";

#[derive(Debug)]
pub struct CcPacket {
    pub sid: u16,
    pub cid: u16,
    pub body: MsgPack,
}

pub fn encode_packet(sid: u16, cid: u16, body: &MsgPack) -> PrismResult<Vec<u8>> {
    let content = body.encode()?;
    let mut out = Vec::with_capacity(8 + content.len());
    out.extend_from_slice(&sid.to_le_bytes());
    out.extend_from_slice(&cid.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&content);
    Ok(out)
}

pub fn registration_packet(visitor_uuid: &str) -> PrismResult<Vec<u8>> {
    let token = format!("{visitor_uuid}@web.cc.163.com");
    let info = MsgPack::Map(vec![
        (MsgPack::Str("22".to_string()), MsgPack::Int(1280)),
        (MsgPack::Str("23".to_string()), MsgPack::Int(720)),
        (
            MsgPack::Str("24".to_string()),
            MsgPack::Str("web".to_string()),
        ),
        (
            MsgPack::Str("25".to_string()),
            MsgPack::Str("Windows NT".to_string()),
        ),
        (
            MsgPack::Str("29".to_string()),
            MsgPack::Str("163_cc".to_string()),
        ),
        (MsgPack::Str("30".to_string()), MsgPack::Str(String::new())),
        (
            MsgPack::Str("31".to_string()),
            MsgPack::Str(USER_AGENT.to_string()),
        ),
        (MsgPack::Str("39".to_string()), MsgPack::Int(0)),
    ]);
    let body = MsgPack::Map(vec![
        (MsgPack::Str("web-cc".to_string()), MsgPack::Uint(now_ms())),
        (
            MsgPack::Str("macAdd".to_string()),
            MsgPack::Str(token.clone()),
        ),
        (
            MsgPack::Str("device_token".to_string()),
            MsgPack::Str(token.clone()),
        ),
        (MsgPack::Str("webccType".to_string()), MsgPack::Int(8382)),
        (
            MsgPack::Str("page_uuid".to_string()),
            MsgPack::Str(visitor_uuid.to_string()),
        ),
        (MsgPack::Str("update_req_info".to_string()), info),
        (MsgPack::Str("memory".to_string()), MsgPack::Int(1)),
        (MsgPack::Str("version".to_string()), MsgPack::Int(1)),
        (
            MsgPack::Str("system".to_string()),
            MsgPack::Str("win".to_string()),
        ),
        (MsgPack::Str("client_type".to_string()), MsgPack::Int(8382)),
        (
            MsgPack::Str("client_source".to_string()),
            MsgPack::Int(8382),
        ),
        (MsgPack::Str("account_id".to_string()), MsgPack::Str(token)),
    ]);
    encode_packet(6144, 2, &body)
}

pub fn subscribe_513_packet() -> PrismResult<Vec<u8>> {
    encode_packet(513, 4, &MsgPack::Map(Vec::new()))
}

pub fn join_packet(
    room_id: i64,
    channel_id: i64,
    game_type: i64,
    visitor_uuid: &str,
) -> PrismResult<Vec<u8>> {
    let body = MsgPack::Map(vec![
        (MsgPack::Str("roomId".to_string()), MsgPack::Int(room_id)),
        (MsgPack::Str("cid".to_string()), MsgPack::Int(channel_id)),
        (
            MsgPack::Str("gametype".to_string()),
            MsgPack::Int(game_type),
        ),
        (MsgPack::Str("hall_version".to_string()), MsgPack::Int(1)),
        (
            MsgPack::Str("motive".to_string()),
            MsgPack::Str(String::new()),
        ),
        (
            MsgPack::Str("account_id".to_string()),
            MsgPack::Str(format!("{visitor_uuid}@web.cc.163.com")),
        ),
        (
            MsgPack::Str("recom_token".to_string()),
            MsgPack::Str(String::new()),
        ),
        (MsgPack::Str("client_type".to_string()), MsgPack::Int(4000)),
    ]);
    encode_packet(512, 1, &body)
}

pub fn heartbeat_packet() -> PrismResult<Vec<u8>> {
    encode_packet(6144, 5, &MsgPack::Map(Vec::new()))
}

pub fn decode_packet(raw: &[u8]) -> PrismResult<CcPacket> {
    if raw.len() < 8 || raw.len() > MAX_INFLATED_BYTES {
        return Err(PrismError::Parse {
            platform: "cc".to_string(),
            message: "cc frame size out of range".to_string(),
        });
    }
    let sid = u16::from_le_bytes([raw[0], raw[1]]);
    let cid = u16::from_le_bytes([raw[2], raw[3]]);
    let flag = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
    let body_bytes = match flag {
        0 => raw[8..].to_vec(),
        1 => {
            if raw.len() < 12 {
                return Err(PrismError::Parse {
                    platform: "cc".to_string(),
                    message: "cc compressed frame too short".to_string(),
                });
            }
            let declared = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]) as usize;
            if declared != raw.len() - 12 {
                return Err(PrismError::Parse {
                    platform: "cc".to_string(),
                    message: "cc compressed length mismatch".to_string(),
                });
            }
            bounded_zlib_decode(&raw[12..], MAX_INFLATED_BYTES)?
        }
        other => {
            return Err(PrismError::Parse {
                platform: "cc".to_string(),
                message: format!("unsupported cc flag {other}"),
            });
        }
    };
    let body = MsgPack::decode(&body_bytes)?;
    Ok(CcPacket { sid, cid, body })
}

fn decode_gift_qty(payload: &MsgPack) -> Option<u32> {
    let raw = payload.get_str("num")?;
    if let Some(n) = raw.as_i64() {
        return u32::try_from(n)
            .ok()
            .filter(|&x| (1..=1_000_000).contains(&x));
    }
    let s = raw.as_str()?;
    if s.is_empty() || s.len() > 9 {
        return None;
    }
    let key = payload
        .get_str("key")
        .and_then(MsgPack::as_str)
        .unwrap_or("");
    if key.len() == 10 {
        let mut digits = String::with_capacity(s.len());
        for ch in s.chars() {
            let pos = key.chars().position(|k| k == ch)?;
            digits.push((b'0' + (pos as u8)) as char);
        }
        digits
            .parse::<u32>()
            .ok()
            .filter(|&x| (1..=1_000_000).contains(&x))
    } else if key.is_empty() {
        s.parse::<u32>()
            .ok()
            .filter(|&x| (1..=1_000_000).contains(&x))
    } else {
        None
    }
}

pub fn decode_messages(packet: &CcPacket, anchor_id: i64) -> Vec<DanmakuEvent> {
    if (packet.sid == 40961 || packet.sid == 41016) && packet.cid == 4 {
        let payload = if packet.sid == 41016 {
            match packet.body.get_str("data") {
                Some(v) => v,
                None => return Vec::new(),
            }
        } else {
            &packet.body
        };
        if anchor_id > 0 {
            if let Some(toid) = payload.get_str("toid").and_then(MsgPack::as_i64) {
                if toid != anchor_id {
                    return Vec::new();
                }
            }
        }
        let hidden = payload
            .get_str("hide_chat_msg")
            .is_some_and(|v| matches!(v, MsgPack::Bool(true) | MsgPack::Int(1) | MsgPack::Uint(1)));
        if hidden {
            return Vec::new();
        }
        let Some(qty) = decode_gift_qty(payload) else {
            return Vec::new();
        };
        let name = payload
            .get_str("gift_name")
            .map(MsgPack::to_lossy_string)
            .unwrap_or_default();
        let sender = payload
            .get_str("fromnick")
            .map(MsgPack::to_lossy_string)
            .unwrap_or_default();
        return vec![DanmakuEvent {
            id: 0,
            kind: DanmakuKind::Gift,
            sender,
            text: format!("{name} ×{qty}"),
            color_rgb: 0xFFD700,
            repeat_count: qty,
            timestamp_ms: now_ms(),
        }];
    }

    if !((packet.sid == 515 && packet.cid == 32785) || (packet.sid == 535 && packet.cid == 32769)) {
        return Vec::new();
    }
    let Some(MsgPack::Arr(rows)) = packet.body.get_str("msg") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for row in rows.iter().take(1024) {
        let Some(text) = row.get_int(4).and_then(MsgPack::as_str) else {
            continue;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed.len() > 8192 {
            continue;
        }
        let mut sender = row
            .get_int(197)
            .map(MsgPack::to_lossy_string)
            .unwrap_or_default();
        if packet.sid == 535 {
            if let Some(raw_profile) = row.get_int(7) {
                match raw_profile {
                    MsgPack::Str(s) => {
                        if let Ok(v) = serde_json::from_str::<Value>(s) {
                            if let Some(nick) = v.get("nickname").and_then(Value::as_str) {
                                sender = nick.to_string();
                            }
                        }
                    }
                    m @ MsgPack::Map(_) => {
                        if let Some(nick) = m.get_str("nickname").and_then(MsgPack::as_str) {
                            sender = nick.to_string();
                        }
                    }
                    _ => {}
                }
            }
        }
        out.push(DanmakuEvent {
            id: 0,
            kind: DanmakuKind::Chat,
            sender,
            text: trimmed.to_string(),
            color_rgb: 0xFF_FFFF,
            repeat_count: 1,
            timestamp_ms: now_ms(),
        });
    }
    out
}

pub fn decode_events(packet: &[u8]) -> Vec<DanmakuEvent> {
    decode_packet(packet)
        .map(|p| decode_messages(&p, 0))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn roundtrips_cc_msgpack_and_compressed_chat() {
        let join = join_packet(101, 202, 1, "uuid-1").unwrap();
        let pkt = decode_packet(&join).unwrap();
        assert_eq!(pkt.sid, 512);
        assert_eq!(pkt.cid, 1);
        assert_eq!(
            pkt.body.get_str("roomId").and_then(MsgPack::as_i64),
            Some(101)
        );

        let chat_body = MsgPack::Map(vec![(
            MsgPack::Str("msg".to_string()),
            MsgPack::Arr(vec![MsgPack::Map(vec![
                (MsgPack::Int(4), MsgPack::Str("6666".to_string())),
                (MsgPack::Int(197), MsgPack::Str("CC玩家".to_string())),
            ])]),
        )])
        .encode()
        .unwrap();
        let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
        z.write_all(&chat_body).unwrap();
        let comp = z.finish().unwrap();
        let mut frame = Vec::new();
        frame.extend_from_slice(&515u16.to_le_bytes());
        frame.extend_from_slice(&32785u16.to_le_bytes());
        frame.extend_from_slice(&1u32.to_le_bytes());
        frame.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        frame.extend_from_slice(&comp);

        let evs = decode_events(&frame);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].sender, "CC玩家");
        assert_eq!(evs[0].text, "6666");
    }
}
