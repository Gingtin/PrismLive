//! Douyin Protobuf `PushFrame` / `Response` codec with bounded gzip decompression (4 MiB cap).

use std::io::Read;

use flate2::read::GzDecoder;
use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};

const MAX_GZIP_DECOMPRESSED_BYTES: usize = 4 * 1024 * 1024;
const MAX_PROTO_DEPTH: usize = 16;

const WIRE_VARINT: u8 = 0;
const WIRE_FIXED64: u8 = 1;
const WIRE_LEN_DELIM: u8 = 2;
const WIRE_START_GROUP: u8 = 3;
const WIRE_END_GROUP: u8 = 4;
const WIRE_FIXED32: u8 = 5;

struct ProtoWriter {
    buf: Vec<u8>,
}

impl ProtoWriter {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }

    fn varint(&mut self, mut val: u64) {
        loop {
            let byte = (val & 0x7F) as u8;
            val >>= 7;
            if val == 0 {
                self.buf.push(byte);
                return;
            }
            self.buf.push(byte | 0x80);
        }
    }

    fn write_varint(&mut self, field: u32, val: u64) {
        self.varint(u64::from(field) << 3 | u64::from(WIRE_VARINT));
        self.varint(val);
    }

    fn write_bytes(&mut self, field: u32, data: &[u8]) {
        self.varint(u64::from(field) << 3 | u64::from(WIRE_LEN_DELIM));
        self.varint(data.len() as u64);
        self.buf.extend_from_slice(data);
    }

    fn write_string(&mut self, field: u32, s: &str) {
        self.write_bytes(field, s.as_bytes());
    }
}

#[derive(Clone)]
enum FieldVal<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

struct ProtoReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ProtoReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn err(&self, msg: &str) -> PrismError {
        PrismError::Parse {
            platform: "douyin".to_string(),
            message: format!("protobuf at {}: {msg}", self.pos),
        }
    }

    fn varint(&mut self) -> PrismResult<u64> {
        let mut out = 0u64;
        for shift in (0..70).step_by(7) {
            let b = *self.data.get(self.pos).ok_or_else(|| self.err("eof"))?;
            self.pos += 1;
            if shift < 64 {
                out |= u64::from(b & 0x7F) << shift;
            }
            if b < 0x80 {
                return Ok(out);
            }
        }
        Err(self.err("varint > 10 bytes"))
    }

    fn take(&mut self, len: usize) -> PrismResult<&'a [u8]> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| self.err("len overflow"))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| self.err("truncated bytes"))?;
        self.pos = end;
        Ok(slice)
    }

    fn skip_group(&mut self, target_num: u32, depth: usize) -> PrismResult<()> {
        if depth > MAX_PROTO_DEPTH {
            return Err(self.err("max depth exceeded"));
        }
        loop {
            let tag = self.varint()?;
            let num = (tag >> 3) as u32;
            let wire = (tag & 7) as u8;
            if num == 0 {
                return Err(self.err("field 0"));
            }
            if wire == WIRE_END_GROUP {
                if num != target_num {
                    return Err(self.err("mismatched group end"));
                }
                return Ok(());
            }
            match wire {
                WIRE_VARINT => {
                    let _ = self.varint()?;
                }
                WIRE_FIXED64 => {
                    let _ = self.take(8)?;
                }
                WIRE_LEN_DELIM => {
                    let len =
                        usize::try_from(self.varint()?).map_err(|_| self.err("length overflow"))?;
                    let _ = self.take(len)?;
                }
                WIRE_START_GROUP => self.skip_group(num, depth + 1)?,
                WIRE_FIXED32 => {
                    let _ = self.take(4)?;
                }
                other => return Err(self.err(&format!("invalid wire type {other}"))),
            }
        }
    }

    fn parse_all(data: &'a [u8], depth: usize) -> PrismResult<Vec<(u32, FieldVal<'a>)>> {
        if depth > MAX_PROTO_DEPTH {
            return Err(PrismError::Parse {
                platform: "douyin".to_string(),
                message: "protobuf max depth exceeded".to_string(),
            });
        }
        let mut r = Self::new(data);
        let mut fields = Vec::new();
        while r.pos < r.data.len() {
            let tag = r.varint()?;
            let num = (tag >> 3) as u32;
            let wire = (tag & 7) as u8;
            if num == 0 {
                return Err(r.err("field number 0"));
            }
            match wire {
                WIRE_VARINT => fields.push((num, FieldVal::Varint(r.varint()?))),
                WIRE_FIXED64 => {
                    let _ = r.take(8)?;
                }
                WIRE_LEN_DELIM => {
                    let len = usize::try_from(r.varint()?).map_err(|_| r.err("length overflow"))?;
                    fields.push((num, FieldVal::Bytes(r.take(len)?)));
                }
                WIRE_START_GROUP => r.skip_group(num, depth + 1)?,
                WIRE_FIXED32 => {
                    let _ = r.take(4)?;
                }
                other => return Err(r.err(&format!("unsupported wire type {other}"))),
            }
        }
        Ok(fields)
    }
}

fn last_varint(fields: &[(u32, FieldVal<'_>)], num: u32) -> Option<u64> {
    fields.iter().rev().find_map(|(n, v)| match (*n, v) {
        (k, FieldVal::Varint(val)) if k == num => Some(*val),
        _ => None,
    })
}

fn last_bytes<'a>(fields: &'a [(u32, FieldVal<'a>)], num: u32) -> Option<&'a [u8]> {
    fields.iter().rev().find_map(|(n, v)| match (*n, v) {
        (k, FieldVal::Bytes(val)) if k == num => Some(*val),
        _ => None,
    })
}

fn last_string(fields: &[(u32, FieldVal<'_>)], num: u32) -> Option<String> {
    last_bytes(fields, num).map(|b| String::from_utf8_lossy(b).into_owned())
}

fn bounded_gunzip(data: &[u8]) -> PrismResult<Vec<u8>> {
    let decoder = GzDecoder::new(data);
    let mut out = Vec::new();
    let mut limited = decoder.take((MAX_GZIP_DECOMPRESSED_BYTES + 1) as u64);
    limited
        .read_to_end(&mut out)
        .map_err(|e| PrismError::Parse {
            platform: "douyin".to_string(),
            message: format!("gzip decode failed: {e}"),
        })?;
    if out.len() > MAX_GZIP_DECOMPRESSED_BYTES {
        return Err(PrismError::SecurityPolicy(
            "douyin gzip payload exceeded 4 MiB safety cap".to_string(),
        ));
    }
    Ok(out)
}

/// Encodes `PushFrame{payloadType: "hb"}`.
pub fn encode_heartbeat() -> Vec<u8> {
    let mut w = ProtoWriter::new();
    w.write_string(7, "hb");
    w.buf
}

/// Encodes `PushFrame{logId, payloadType: "ack", payload: internalExt}`.
pub fn encode_ack(log_id: u64, internal_ext: &str) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    w.write_varint(2, log_id);
    w.write_string(7, "ack");
    w.write_string(8, internal_ext);
    w.buf
}

fn decode_chat_message(payload: &[u8], envelope_id: u64) -> Option<DanmakuEvent> {
    let fields = ProtoReader::parse_all(payload, 1).ok()?;
    let text = last_string(&fields, 3)?;
    if text.is_empty() {
        return None;
    }
    let common_id = last_bytes(&fields, 1)
        .and_then(|b| ProtoReader::parse_all(b, 2).ok())
        .and_then(|cf| last_varint(&cf, 2))
        .unwrap_or(0);
    let sender = last_bytes(&fields, 2)
        .and_then(|b| ProtoReader::parse_all(b, 2).ok())
        .and_then(|uf| last_string(&uf, 3))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "抖音观众".to_string());
    let id = if common_id > 0 {
        common_id
    } else {
        envelope_id
    };
    Some(DanmakuEvent {
        id,
        kind: DanmakuKind::Chat,
        sender,
        text,
        color_rgb: 0xFF_FFFF,
        repeat_count: 1,
        timestamp_ms: 0,
    })
}

fn decode_gift_message(payload: &[u8], envelope_id: u64) -> Option<DanmakuEvent> {
    if payload.len() > 262_144 {
        return None;
    }
    let fields = ProtoReader::parse_all(payload, 1).ok()?;
    let gift_name = last_bytes(&fields, 15)
        .and_then(|b| ProtoReader::parse_all(b, 2).ok())
        .and_then(|gf| last_string(&gf, 16))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    let qty = last_varint(&fields, 5)
        .filter(|&v| v > 0)
        .or_else(|| last_varint(&fields, 4).filter(|&v| v > 0))
        .or_else(|| last_varint(&fields, 6).filter(|&v| v > 0))
        .unwrap_or(1);
    let sender = last_bytes(&fields, 7)
        .and_then(|b| ProtoReader::parse_all(b, 2).ok())
        .and_then(|uf| last_string(&uf, 3))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "抖音观众".to_string());
    let repeat_count = u32::try_from(qty.min(1_000_000)).unwrap_or(1);
    Some(DanmakuEvent {
        id: envelope_id,
        kind: DanmakuKind::Gift,
        sender,
        text: format!("{gift_name} ×{repeat_count}"),
        color_rgb: 0xFF_D700,
        repeat_count,
        timestamp_ms: 0,
    })
}

/// Decodes one Douyin binary `PushFrame`, returning `(optional_ack_frame, events)`.
pub fn decode_frame(data: &[u8]) -> PrismResult<(Option<Vec<u8>>, Vec<DanmakuEvent>)> {
    let push = ProtoReader::parse_all(data, 0)?;
    let log_id = last_varint(&push, 2).unwrap_or(0);
    let encoding = last_string(&push, 6).unwrap_or_default();
    let payload = last_bytes(&push, 8).unwrap_or(&[]);
    if payload.is_empty() {
        return Ok((None, vec![]));
    }
    let is_gzip = encoding.eq_ignore_ascii_case("gzip")
        || (payload.len() >= 2 && payload[0] == 0x1F && payload[1] == 0x8B);
    let owned_body;
    let body = if is_gzip {
        owned_body = bounded_gunzip(payload)?;
        owned_body.as_slice()
    } else {
        payload
    };

    let response = ProtoReader::parse_all(body, 0)?;
    let need_ack = (last_varint(&response, 9).unwrap_or(0) & 0xFFFF_FFFF) != 0;
    let internal_ext = last_string(&response, 5).unwrap_or_default();
    let ack = if need_ack {
        Some(encode_ack(log_id, &internal_ext))
    } else {
        None
    };

    let mut events = Vec::new();
    for (num, val) in &response {
        if *num != 1 {
            continue;
        }
        let FieldVal::Bytes(env_bytes) = val else {
            continue;
        };
        let Ok(env) = ProtoReader::parse_all(env_bytes, 1) else {
            continue;
        };
        let method = last_string(&env, 1).unwrap_or_default();
        let env_payload = last_bytes(&env, 2).unwrap_or(&[]);
        let msg_id = last_varint(&env, 3).unwrap_or(0);
        match method.as_str() {
            "WebcastChatMessage" => {
                if let Some(ev) = decode_chat_message(env_payload, msg_id) {
                    events.push(ev);
                }
            }
            "WebcastGiftMessage" => {
                if let Some(ev) = decode_gift_message(env_payload, msg_id) {
                    events.push(ev);
                }
            }
            _ => {}
        }
    }

    Ok((ack, events))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn decodes_gzipped_douyin_chat_push_frame_and_emits_ack() {
        let mut user = ProtoWriter::new();
        user.write_string(3, "抖音老铁");

        let mut chat = ProtoWriter::new();
        chat.write_bytes(2, &user.buf);
        chat.write_string(3, "直播间声音很清晰");

        let mut env = ProtoWriter::new();
        env.write_string(1, "WebcastChatMessage");
        env.write_bytes(2, &chat.buf);
        env.write_varint(3, 777);

        let mut resp = ProtoWriter::new();
        resp.write_bytes(1, &env.buf);
        resp.write_string(5, "ext-abc");
        resp.write_varint(9, 1);

        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&resp.buf).unwrap();
        let compressed = gz.finish().unwrap();

        let mut push = ProtoWriter::new();
        push.write_varint(2, 42);
        push.write_string(6, "gzip");
        push.write_bytes(8, &compressed);

        let (ack, events) = decode_frame(&push.buf).unwrap();
        assert!(ack.is_some());
        let ack_fields = ProtoReader::parse_all(ack.as_deref().unwrap(), 0).unwrap();
        assert_eq!(last_varint(&ack_fields, 2), Some(42));
        assert_eq!(last_string(&ack_fields, 7).as_deref(), Some("ack"));
        assert_eq!(last_string(&ack_fields, 8).as_deref(), Some("ext-abc"));

        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, DanmakuKind::Chat);
        assert_eq!(events[0].sender, "抖音老铁");
        assert_eq!(events[0].text, "直播间声音很清晰");
        assert_eq!(events[0].id, 777);
    }

    #[test]
    fn rejects_truncated_protobuf_without_panic() {
        assert!(decode_frame(&[0x08, 0xFF, 0xFF]).is_err());
        assert!(decode_frame(&[0x00]).is_err());
    }
}
