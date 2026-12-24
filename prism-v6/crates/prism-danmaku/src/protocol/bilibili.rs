//! Bilibili live danmaku binary framing codec (16-byte Big-Endian header + zlib inflation).

use std::io::Read;

use flate2::read::ZlibDecoder;
use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};
use serde_json::Value;

pub const HEADER_LEN: usize = 16;
pub const PROTO_PLAIN_JSON: u16 = 0;
pub const PROTO_HEARTBEAT_INT: u16 = 1;
pub const PROTO_ZLIB: u16 = 2;
pub const PROTO_BROTLI: u16 = 3;

pub const OP_HEARTBEAT: u32 = 2;
pub const OP_HEARTBEAT_REPLY: u32 = 3;
pub const OP_MESSAGE: u32 = 5;
pub const OP_AUTH: u32 = 7;
pub const OP_AUTH_REPLY: u32 = 8;

/// Maximum decompressed payload size (4 MiB) to guard against zip-bomb frames.
const MAX_INFLATED_BYTES: usize = 4 * 1024 * 1024;
const MAX_RECURSION_DEPTH: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BilibiliFrame {
    HeartbeatReply { popularity: u32 },
    AuthReply { code: i64 },
    Event(DanmakuEvent),
}

pub fn encode_packet(proto_ver: u16, op: u32, seq: u32, body: &[u8]) -> Vec<u8> {
    let total_len = u32::try_from(HEADER_LEN.saturating_add(body.len())).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(HEADER_LEN + body.len());
    out.extend_from_slice(&total_len.to_be_bytes());
    out.extend_from_slice(&(HEADER_LEN as u16).to_be_bytes());
    out.extend_from_slice(&proto_ver.to_be_bytes());
    out.extend_from_slice(&op.to_be_bytes());
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(body);
    out
}

pub fn encode_auth_packet(room_id: u64, uid: u64, token: &str) -> Vec<u8> {
    let payload = serde_json::json!({
        "uid": uid,
        "roomid": room_id,
        "protover": 2,
        "platform": "web",
        "type": 2,
        "key": token,
    });
    encode_packet(
        PROTO_HEARTBEAT_INT,
        OP_AUTH,
        1,
        payload.to_string().as_bytes(),
    )
}

/// Encodes a `protover: 3` (Brotli-enabled) Bilibili auth packet, including `buvid` when present.
pub fn encode_auth_packet_v3(room_id: u64, uid: u64, token: &str, buvid: &str) -> Vec<u8> {
    let mut payload = serde_json::json!({
        "uid": uid,
        "roomid": room_id,
        "protover": 3,
        "platform": "web",
        "type": 2,
        "key": token,
    });
    if !buvid.trim().is_empty() {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("buvid".to_string(), Value::String(buvid.trim().to_string()));
        }
    }
    encode_packet(
        PROTO_HEARTBEAT_INT,
        OP_AUTH,
        1,
        payload.to_string().as_bytes(),
    )
}

pub fn encode_heartbeat_packet() -> Vec<u8> {
    encode_packet(PROTO_HEARTBEAT_INT, OP_HEARTBEAT, 1, b"[object Object]")
}

/// Decodes one or more concatenated Bilibili binary frames (including zlib-compressed batches).
pub fn decode_frames(data: &[u8]) -> PrismResult<Vec<BilibiliFrame>> {
    let mut out = Vec::new();
    decode_frames_inner(data, 0, &mut out)?;
    Ok(out)
}

fn decode_frames_inner(data: &[u8], depth: usize, out: &mut Vec<BilibiliFrame>) -> PrismResult<()> {
    if depth > MAX_RECURSION_DEPTH {
        return Err(PrismError::Parse {
            platform: "bilibili".to_string(),
            message: "exceeded nested frame recursion limit".to_string(),
        });
    }

    let mut offset = 0usize;
    while offset < data.len() {
        let remaining = data.len() - offset;
        if remaining < HEADER_LEN {
            return Err(PrismError::Parse {
                platform: "bilibili".to_string(),
                message: format!("truncated frame header ({remaining} bytes)"),
            });
        }

        let slice = &data[offset..];
        let packet_len = u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]) as usize;
        let header_len = u16::from_be_bytes([slice[4], slice[5]]) as usize;
        let proto_ver = u16::from_be_bytes([slice[6], slice[7]]);
        let op = u32::from_be_bytes([slice[8], slice[9], slice[10], slice[11]]);

        if packet_len < header_len || header_len < HEADER_LEN || packet_len > remaining {
            return Err(PrismError::Parse {
                platform: "bilibili".to_string(),
                message: format!(
                    "invalid frame lengths: packet_len={packet_len}, header_len={header_len}, remaining={remaining}"
                ),
            });
        }

        let body = &slice[header_len..packet_len];
        offset += packet_len;

        match (proto_ver, op) {
            (PROTO_ZLIB, OP_MESSAGE) => {
                let mut decoder = ZlibDecoder::new(body).take((MAX_INFLATED_BYTES + 1) as u64);
                let mut inflated = Vec::new();
                decoder
                    .read_to_end(&mut inflated)
                    .map_err(|e| PrismError::Parse {
                        platform: "bilibili".to_string(),
                        message: format!("zlib decode error: {e}"),
                    })?;
                if inflated.len() > MAX_INFLATED_BYTES {
                    return Err(PrismError::Parse {
                        platform: "bilibili".to_string(),
                        message: "inflated frame exceeded 4 MiB safety cap".to_string(),
                    });
                }
                decode_frames_inner(&inflated, depth + 1, out)?;
            }
            (PROTO_BROTLI, OP_MESSAGE) => {
                let mut decoder = brotli_decompressor::Decompressor::new(body, 4096)
                    .take((MAX_INFLATED_BYTES + 1) as u64);
                let mut inflated = Vec::new();
                decoder
                    .read_to_end(&mut inflated)
                    .map_err(|e| PrismError::Parse {
                        platform: "bilibili".to_string(),
                        message: format!("brotli decode error: {e}"),
                    })?;
                if inflated.len() > MAX_INFLATED_BYTES {
                    return Err(PrismError::Parse {
                        platform: "bilibili".to_string(),
                        message: "brotli frame exceeded 4 MiB safety cap".to_string(),
                    });
                }
                decode_frames_inner(&inflated, depth + 1, out)?;
            }
            (_, OP_HEARTBEAT_REPLY) => {
                if body.len() >= 4 {
                    let popularity = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
                    out.push(BilibiliFrame::HeartbeatReply { popularity });
                }
            }
            (_, OP_AUTH_REPLY) => {
                let code = serde_json::from_slice::<Value>(body)
                    .ok()
                    .and_then(|v| v.get("code").and_then(Value::as_i64))
                    .unwrap_or(0);
                out.push(BilibiliFrame::AuthReply { code });
            }
            (PROTO_PLAIN_JSON, OP_MESSAGE) => {
                if let Some(ev) = parse_json_command(body) {
                    out.push(BilibiliFrame::Event(ev));
                }
            }
            _ => {}
        }
    }

    Ok(())
}

fn parse_json_command(body: &[u8]) -> Option<DanmakuEvent> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let cmd = v.get("cmd").and_then(Value::as_str)?;

    if cmd.starts_with("DANMU_MSG") {
        let info = v.get("info")?.as_array()?;
        let text = info.get(1)?.as_str()?.to_string();
        let sender = info
            .get(2)
            .and_then(Value::as_array)
            .and_then(|u| u.get(1))
            .and_then(Value::as_str)
            .unwrap_or("观众")
            .to_string();
        let color_rgb = info
            .first()
            .and_then(Value::as_array)
            .and_then(|meta| meta.get(3))
            .and_then(Value::as_u64)
            .and_then(|c| u32::try_from(c).ok())
            .unwrap_or(0xFFFFFF);
        let ts = info
            .first()
            .and_then(Value::as_array)
            .and_then(|meta| meta.get(4))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        return Some(DanmakuEvent {
            id: ts,
            kind: DanmakuKind::Chat,
            sender,
            text,
            color_rgb,
            repeat_count: 1,
            timestamp_ms: ts,
        });
    }

    if cmd == "SUPER_CHAT_MESSAGE" {
        let data = v.get("data")?;
        let text = data.get("message").and_then(Value::as_str)?.to_string();
        let sender = data
            .get("user_info")
            .and_then(|u| u.get("uname"))
            .and_then(Value::as_str)
            .unwrap_or("SC")
            .to_string();
        let id = data.get("id").and_then(Value::as_u64).unwrap_or(0);
        let ts = data
            .get("start_time")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .saturating_mul(1000);
        return Some(DanmakuEvent {
            id,
            kind: DanmakuKind::SuperChat,
            sender,
            text,
            color_rgb: 0xFFD700,
            repeat_count: 1,
            timestamp_ms: ts,
        });
    }

    if cmd == "SEND_GIFT" {
        let data = v.get("data")?;
        let sender = data
            .get("uname")
            .and_then(Value::as_str)
            .unwrap_or("观众")
            .to_string();
        let gift_name = data
            .get("giftName")
            .and_then(Value::as_str)
            .unwrap_or("礼物");
        let num = data.get("num").and_then(Value::as_u64).unwrap_or(1);
        let ts = data
            .get("timestamp")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .saturating_mul(1000);
        return Some(DanmakuEvent {
            id: ts,
            kind: DanmakuKind::Gift,
            sender,
            text: format!("赠送 {gift_name} ×{num}"),
            color_rgb: 0xFF69B4,
            repeat_count: u32::try_from(num).unwrap_or(u32::MAX),
            timestamp_ms: ts,
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn encodes_auth_and_decodes_nested_zlib_danmaku_and_superchat() {
        let auth = encode_auth_packet(21452505, 0, "tok123");
        assert!(auth.len() > HEADER_LEN);

        let chat_json = r#"{"cmd":"DANMU_MSG","info":[[0,1,25,16777215,1700000000000],"这首吉他弹唱太绝了",[1001,"旅人甲"]]}"#.as_bytes();
        let sc_json = r#"{"cmd":"SUPER_CHAT_MESSAGE","data":{"id":42,"start_time":1700000001,"message":"求点一首夜曲","user_info":{"uname":"听歌人"}}}"#.as_bytes();

        let mut inner = Vec::new();
        inner.extend_from_slice(&encode_packet(PROTO_PLAIN_JSON, OP_MESSAGE, 0, chat_json));
        inner.extend_from_slice(&encode_packet(PROTO_PLAIN_JSON, OP_MESSAGE, 0, sc_json));

        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&inner).unwrap();
        let compressed = enc.finish().unwrap();

        let outer = encode_packet(PROTO_ZLIB, OP_MESSAGE, 0, &compressed);
        let frames = decode_frames(&outer).unwrap();
        assert_eq!(frames.len(), 2);

        match &frames[0] {
            BilibiliFrame::Event(ev) => {
                assert_eq!(ev.kind, DanmakuKind::Chat);
                assert_eq!(ev.sender, "旅人甲");
                assert_eq!(ev.text, "这首吉他弹唱太绝了");
            }
            other => panic!("unexpected frame: {other:?}"),
        }
        match &frames[1] {
            BilibiliFrame::Event(ev) => {
                assert_eq!(ev.kind, DanmakuKind::SuperChat);
                assert_eq!(ev.sender, "听歌人");
                assert_eq!(ev.text, "求点一首夜曲");
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }

    #[test]
    fn rejects_truncated_frame_without_panic() {
        assert!(decode_frames(&[0x00, 0x00, 0x00, 0x20, 0x00]).is_err());
    }

    #[test]
    fn rejects_zlib_zip_bomb_and_excessive_nesting_safely() {
        // 1. Zip bomb: 5 MiB of zeros compresses to ~5 KiB, must fail 4 MiB cap cleanly.
        let bomb_raw = vec![0u8; 5 * 1024 * 1024];
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(&bomb_raw).unwrap();
        let bomb_compressed = enc.finish().unwrap();
        let bomb_frame = encode_packet(PROTO_ZLIB, OP_MESSAGE, 0, &bomb_compressed);
        let err = decode_frames(&bomb_frame).unwrap_err();
        assert!(err.to_string().contains("4 MiB"));

        // 2. Excessively nested zlib frames (depth 5 > MAX_RECURSION_DEPTH 3)
        let mut payload = encode_packet(PROTO_PLAIN_JSON, OP_MESSAGE, 0, b"{}");
        for _ in 0..5 {
            let mut z = ZlibEncoder::new(Vec::new(), Compression::fast());
            z.write_all(&payload).unwrap();
            let comp = z.finish().unwrap();
            payload = encode_packet(PROTO_ZLIB, OP_MESSAGE, 0, &comp);
        }
        let nest_err = decode_frames(&payload).unwrap_err();
        assert!(nest_err.to_string().contains("recursion"));

        // 3. Adversarial 0xFFFFFFFF / zero lengths never panic
        assert!(decode_frames(&[0xFF; 16]).is_err());
        assert!(decode_frames(&[0x00; 16]).is_err());
    }

    /// Wraps raw bytes in a valid RFC 7932 uncompressed Brotli metablock stream.
    fn wrap_brotli_uncompressed(raw: &[u8]) -> Vec<u8> {
        // WBITS=16 (1 bit: 0), ISLAST=0 (1 bit: 0), MNIBBLES=4 (2 bits: 00),
        // MLEN-1 (16 bits LE), ISUNCOMPRESSED=1 (1 bit: 1), 3 zero pad bits -> 3 bytes.
        let mlen_minus_1 = (raw.len() - 1) as u32;
        let header_bits: u32 = (mlen_minus_1 << 4) | (1 << 20);
        let mut out = Vec::with_capacity(4 + raw.len());
        out.push((header_bits & 0xFF) as u8);
        out.push(((header_bits >> 8) & 0xFF) as u8);
        out.push(((header_bits >> 16) & 0xFF) as u8);
        out.extend_from_slice(raw);
        out.push(0x03); // ISLAST=1, ISLASTEMPTY=1
        out
    }

    #[test]
    fn encodes_auth_v3_and_decodes_brotli_frames_and_rejects_corrupt_brotli() {
        let auth = encode_auth_packet_v3(21452505, 99, "tok_v3", "buv_test");
        let auth_json: Value = serde_json::from_slice(&auth[HEADER_LEN..]).unwrap();
        assert_eq!(auth_json["protover"], 3);
        assert_eq!(auth_json["buvid"], "buv_test");

        let chat_json =
            r#"{"cmd":"DANMU_MSG","info":[[0,1,25,16777215,1700000002000],"Brotli弹幕测试",[1,"测试观众"]]}"#
                .as_bytes();
        let inner = encode_packet(PROTO_PLAIN_JSON, OP_MESSAGE, 0, chat_json);
        let brotli_body = wrap_brotli_uncompressed(&inner);
        let outer = encode_packet(PROTO_BROTLI, OP_MESSAGE, 0, &brotli_body);

        let frames = decode_frames(&outer).unwrap();
        assert_eq!(frames.len(), 1);
        match &frames[0] {
            BilibiliFrame::Event(ev) => assert_eq!(ev.text, "Brotli弹幕测试"),
            other => panic!("unexpected frame: {other:?}"),
        }

        // Corrupt Brotli payload must fail cleanly without panic.
        let bad = encode_packet(PROTO_BROTLI, OP_MESSAGE, 0, &[0xFF, 0xFE, 0xFD, 0xFC]);
        assert!(decode_frames(&bad).is_err());
    }
}
