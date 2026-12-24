//! Huya Tars binary codec and danmaku protocol (WSCmd 16/20/7/22; URIs 1400/6501/8006).

use std::collections::HashMap;

use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};

pub const CMD_REGISTER_GROUP: i64 = 16;
pub const CMD_HEARTBEAT: i64 = 20;
pub const CMD_PUSH: i64 = 7;
pub const CMD_BATCH_PUSH: i64 = 22;

pub const URI_CHAT: i64 = 1400;
pub const URI_GIFT: i64 = 6501;

const T_INT8: u8 = 0;
const T_INT16: u8 = 1;
const T_INT32: u8 = 2;
const T_INT64: u8 = 3;
const T_FLOAT32: u8 = 4;
const T_FLOAT64: u8 = 5;
const T_STRING1: u8 = 6;
const T_STRING4: u8 = 7;
const T_MAP: u8 = 8;
const T_LIST: u8 = 9;
const T_STRUCT_BEGIN: u8 = 10;
const T_STRUCT_END: u8 = 11;
const T_ZERO: u8 = 12;
const T_SIMPLE_LIST: u8 = 13;

const MAX_DEPTH: usize = 32;

struct TarsWriter {
    buf: Vec<u8>,
}

impl TarsWriter {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }

    fn head(&mut self, ty: u8, tag: u8) {
        if tag < 15 {
            self.buf.push((tag << 4) | ty);
        } else {
            self.buf.push(0xF0 | ty);
            self.buf.push(tag);
        }
    }

    fn write_int(&mut self, tag: u8, val: i64) {
        if val == 0 {
            self.head(T_ZERO, tag);
        } else if let Ok(v) = i8::try_from(val) {
            self.head(T_INT8, tag);
            self.buf.push(v as u8);
        } else if let Ok(v) = i16::try_from(val) {
            self.head(T_INT16, tag);
            self.buf.extend_from_slice(&v.to_be_bytes());
        } else if let Ok(v) = i32::try_from(val) {
            self.head(T_INT32, tag);
            self.buf.extend_from_slice(&v.to_be_bytes());
        } else {
            self.head(T_INT64, tag);
            self.buf.extend_from_slice(&val.to_be_bytes());
        }
    }

    fn write_string(&mut self, tag: u8, s: &str) {
        let bytes = s.as_bytes();
        if bytes.len() <= 255 {
            self.head(T_STRING1, tag);
            self.buf.push(bytes.len() as u8);
        } else {
            self.head(T_STRING4, tag);
            let len = i32::try_from(bytes.len()).unwrap_or(i32::MAX);
            self.buf.extend_from_slice(&len.to_be_bytes());
        }
        self.buf.extend_from_slice(bytes);
    }

    fn write_bytes(&mut self, tag: u8, data: &[u8]) {
        self.head(T_SIMPLE_LIST, tag);
        self.head(T_INT8, 0);
        self.write_int(0, i64::try_from(data.len()).unwrap_or(i64::MAX));
        self.buf.extend_from_slice(data);
    }

    fn write_string_list(&mut self, tag: u8, items: &[String]) {
        self.head(T_LIST, tag);
        self.write_int(0, i64::try_from(items.len()).unwrap_or(i64::MAX));
        for item in items {
            self.write_string(0, item);
        }
    }
}

#[derive(Debug, Clone)]
enum TarsValue {
    Int(i64),
    String(String),
    Bytes(Vec<u8>),
    Struct(HashMap<u8, TarsValue>),
    List(Vec<TarsValue>),
    Other,
}

#[derive(Debug, Clone)]
struct TarsStruct {
    fields: HashMap<u8, TarsValue>,
}

impl TarsStruct {
    fn integer(&self, tag: u8) -> Option<i64> {
        match self.fields.get(&tag) {
            Some(TarsValue::Int(v)) => Some(*v),
            _ => None,
        }
    }

    fn string(&self, tag: u8) -> Option<&str> {
        match self.fields.get(&tag) {
            Some(TarsValue::String(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    fn bytes(&self, tag: u8) -> Option<&[u8]> {
        match self.fields.get(&tag) {
            Some(TarsValue::Bytes(b)) => Some(b.as_slice()),
            _ => None,
        }
    }

    fn nested(&self, tag: u8) -> Option<&HashMap<u8, TarsValue>> {
        match self.fields.get(&tag) {
            Some(TarsValue::Struct(m)) => Some(m),
            _ => None,
        }
    }

    fn list(&self, tag: u8) -> &[TarsValue] {
        match self.fields.get(&tag) {
            Some(TarsValue::List(l)) => l.as_slice(),
            _ => &[],
        }
    }
}

struct TarsReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> TarsReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn err(&self, msg: &str) -> PrismError {
        PrismError::Parse {
            platform: "huya".to_string(),
            message: format!("tars at {}: {msg}", self.pos),
        }
    }

    fn byte(&mut self) -> PrismResult<u8> {
        let b = *self.data.get(self.pos).ok_or_else(|| self.err("eof"))?;
        self.pos += 1;
        Ok(b)
    }

    fn take(&mut self, len: usize) -> PrismResult<&'a [u8]> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| self.err("length overflow"))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| self.err("truncated slice"))?;
        self.pos = end;
        Ok(slice)
    }

    fn head(&mut self) -> PrismResult<(u8, u8)> {
        let first = self.byte()?;
        let ty = first & 0x0F;
        let mut tag = first >> 4;
        if tag == 15 {
            tag = self.byte()?;
        }
        Ok((ty, tag))
    }

    fn read_int(&mut self, ty: u8) -> PrismResult<i64> {
        match ty {
            T_ZERO => Ok(0),
            T_INT8 => Ok(i64::from(self.byte()? as i8)),
            T_INT16 => {
                let b = self.take(2)?;
                Ok(i64::from(i16::from_be_bytes([b[0], b[1]])))
            }
            T_INT32 => {
                let b = self.take(4)?;
                Ok(i64::from(i32::from_be_bytes([b[0], b[1], b[2], b[3]])))
            }
            T_INT64 => {
                let b = self.take(8)?;
                Ok(i64::from_be_bytes([
                    b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                ]))
            }
            other => Err(self.err(&format!("expected int, got type {other}"))),
        }
    }

    fn read_size(&mut self) -> PrismResult<usize> {
        let (ty, _) = self.head()?;
        let size = self.read_int(ty)?;
        let size_u = usize::try_from(size).map_err(|_| self.err("negative container size"))?;
        let remaining = self.data.len().saturating_sub(self.pos);
        if size_u > remaining {
            return Err(self.err("container size exceeds remaining bytes"));
        }
        Ok(size_u)
    }

    fn read_fields(&mut self, depth: usize) -> PrismResult<TarsStruct> {
        if depth > MAX_DEPTH {
            return Err(self.err("max nesting depth exceeded"));
        }
        let mut fields = HashMap::new();
        while self.pos < self.data.len() {
            let (ty, tag) = self.head()?;
            if ty == T_STRUCT_END {
                if depth == 0 {
                    return Err(self.err("unexpected struct end at root"));
                }
                return Ok(TarsStruct { fields });
            }
            let val = self.read_value(ty, depth)?;
            fields.insert(tag, val);
        }
        if depth > 0 {
            return Err(self.err("unterminated struct"));
        }
        Ok(TarsStruct { fields })
    }

    fn read_value(&mut self, ty: u8, depth: usize) -> PrismResult<TarsValue> {
        match ty {
            T_ZERO | T_INT8 | T_INT16 | T_INT32 | T_INT64 => Ok(TarsValue::Int(self.read_int(ty)?)),
            T_FLOAT32 => {
                let _ = self.take(4)?;
                Ok(TarsValue::Other)
            }
            T_FLOAT64 => {
                let _ = self.take(8)?;
                Ok(TarsValue::Other)
            }
            T_STRING1 => {
                let len = usize::from(self.byte()?);
                let s = String::from_utf8_lossy(self.take(len)?).into_owned();
                Ok(TarsValue::String(s))
            }
            T_STRING4 => {
                let b = self.take(4)?;
                let len = i32::from_be_bytes([b[0], b[1], b[2], b[3]]);
                let len_u = usize::try_from(len).map_err(|_| self.err("negative string4 len"))?;
                let s = String::from_utf8_lossy(self.take(len_u)?).into_owned();
                Ok(TarsValue::String(s))
            }
            T_SIMPLE_LIST => {
                let (elem_ty, _) = self.head()?;
                if elem_ty != T_INT8 {
                    return Err(self.err("unsupported simple list element type"));
                }
                let size = self.read_size()?;
                Ok(TarsValue::Bytes(self.take(size)?.to_vec()))
            }
            T_LIST => {
                let size = self.read_size()?;
                let mut items = Vec::with_capacity(size.min(1024));
                for _ in 0..size {
                    let (ety, _) = self.head()?;
                    if ety == T_STRUCT_END {
                        return Err(self.err("struct end inside list"));
                    }
                    items.push(self.read_value(ety, depth)?);
                }
                Ok(TarsValue::List(items))
            }
            T_MAP => {
                let size = self.read_size()?;
                for _ in 0..size {
                    let (kty, _) = self.head()?;
                    let _ = self.read_value(kty, depth)?;
                    let (vty, _) = self.head()?;
                    let _ = self.read_value(vty, depth)?;
                }
                Ok(TarsValue::Other)
            }
            T_STRUCT_BEGIN => {
                let inner = self.read_fields(depth + 1)?;
                Ok(TarsValue::Struct(inner.fields))
            }
            other => Err(self.err(&format!("unknown wire type {other}"))),
        }
    }
}

fn decode_tars(bytes: &[u8]) -> PrismResult<TarsStruct> {
    TarsReader::new(bytes).read_fields(0)
}

/// Encodes command 16 (`EWSCmdC2S_RegisterGroupReq`) for `live:{uid}` and `chat:{uid}`.
pub fn encode_register(uid: u64) -> Vec<u8> {
    let mut payload = TarsWriter::new();
    let groups = vec![format!("live:{uid}"), format!("chat:{uid}")];
    payload.write_string_list(0, &groups);
    payload.write_string(1, "");

    let mut outer = TarsWriter::new();
    outer.write_int(0, CMD_REGISTER_GROUP);
    outer.write_bytes(1, &payload.buf);
    outer.buf
}

/// Encodes command 20 (`EWSCmdC2S_HeartBeatReq`).
pub fn encode_heartbeat() -> Vec<u8> {
    let mut outer = TarsWriter::new();
    outer.write_int(0, CMD_HEARTBEAT);
    outer.write_bytes(1, &[]);
    outer.buf
}

fn decode_chat(body: &[u8], msg_id: i64) -> Option<DanmakuEvent> {
    let notice = decode_tars(body).ok()?;
    let text = notice.string(3)?.to_string();
    if text.is_empty() {
        return None;
    }
    let sender = notice
        .nested(0)
        .and_then(|s| match s.get(&2) {
            Some(TarsValue::String(name)) if !name.is_empty() => Some(name.clone()),
            _ => None,
        })
        .unwrap_or_else(|| "虎牙观众".to_string());
    let raw_color = notice
        .nested(6)
        .and_then(|f| match f.get(&0) {
            Some(TarsValue::Int(c)) if *c > 0 => Some((*c as u32) & 0x00FF_FFFF),
            _ => None,
        })
        .unwrap_or(0xFF_FFFF);
    Some(DanmakuEvent {
        id: u64::try_from(msg_id.max(0)).unwrap_or(0),
        kind: DanmakuKind::Chat,
        sender,
        text,
        color_rgb: raw_color,
        repeat_count: 1,
        timestamp_ms: 0,
    })
}

fn decode_gift(body: &[u8], msg_id: i64) -> Option<DanmakuEvent> {
    let pkt = decode_tars(body).ok()?;
    let name = pkt.string(20)?.trim();
    if name.is_empty() {
        return None;
    }
    let count = pkt
        .integer(2)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n > 0)
        .unwrap_or(1);
    let sender = pkt
        .string(6)
        .filter(|s| !s.is_empty())
        .unwrap_or("虎牙观众")
        .to_string();
    Some(DanmakuEvent {
        id: u64::try_from(msg_id.max(0)).unwrap_or(0),
        kind: DanmakuKind::Gift,
        sender,
        text: format!("{name} ×{count}"),
        color_rgb: 0xFF_D700,
        repeat_count: count,
        timestamp_ms: 0,
    })
}

/// Decodes a Huya Tars WebSocket frame (commands 7 and 22) into normalized `DanmakuEvent`s.
pub fn decode_frames(data: &[u8]) -> PrismResult<Vec<DanmakuEvent>> {
    let outer = decode_tars(data)?;
    let cmd = outer.integer(0).unwrap_or(0);
    let Some(payload) = outer.bytes(1) else {
        return Ok(vec![]);
    };
    let mut events = Vec::new();
    match cmd {
        CMD_PUSH => {
            if let Ok(push) = decode_tars(payload) {
                let uri = push.integer(1).unwrap_or(0);
                let msg_id = push.integer(5).unwrap_or(0);
                if let Some(body) = push.bytes(2) {
                    if let Some(ev) = dispatch_item(uri, body, msg_id) {
                        events.push(ev);
                    }
                }
            }
        }
        CMD_BATCH_PUSH => {
            if let Ok(batch) = decode_tars(payload) {
                for entry in batch.list(1) {
                    let TarsValue::Struct(map) = entry else {
                        continue;
                    };
                    let item = TarsStruct {
                        fields: map.clone(),
                    };
                    let uri = item.integer(0).unwrap_or(0);
                    let msg_id = item.integer(2).unwrap_or(0);
                    if let Some(body) = item.bytes(1) {
                        if let Some(ev) = dispatch_item(uri, body, msg_id) {
                            events.push(ev);
                        }
                    }
                }
            }
        }
        _ => {}
    }
    Ok(events)
}

fn dispatch_item(uri: i64, body: &[u8], msg_id: i64) -> Option<DanmakuEvent> {
    match uri {
        URI_CHAT => decode_chat(body, msg_id),
        URI_GIFT => decode_gift(body, msg_id),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_register_heartbeat_and_decodes_chat_push() {
        let reg = encode_register(123456);
        let outer = decode_tars(&reg).unwrap();
        assert_eq!(outer.integer(0), Some(CMD_REGISTER_GROUP));
        assert!(outer.bytes(1).is_some());

        let hb = encode_heartbeat();
        assert_eq!(decode_tars(&hb).unwrap().integer(0), Some(CMD_HEARTBEAT));

        // Build a synthetic CMD_PUSH (7) containing URI_CHAT (1400)
        let mut sender = TarsWriter::new();
        sender.write_int(0, 42);
        sender.write_string(2, "虎牙水友");

        let mut notice = TarsWriter::new();
        notice.head(T_STRUCT_BEGIN, 0);
        notice.buf.extend_from_slice(&sender.buf);
        notice.head(T_STRUCT_END, 0);
        notice.write_string(3, "虎牙弹幕通了!");

        let mut push = TarsWriter::new();
        push.write_int(1, URI_CHAT);
        push.write_bytes(2, &notice.buf);
        push.write_int(5, 999);

        let mut frame = TarsWriter::new();
        frame.write_int(0, CMD_PUSH);
        frame.write_bytes(1, &push.buf);

        let events = decode_frames(&frame.buf).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, DanmakuKind::Chat);
        assert_eq!(events[0].sender, "虎牙水友");
        assert_eq!(events[0].text, "虎牙弹幕通了!");
        assert_eq!(events[0].id, 999);
    }

    #[test]
    fn rejects_malformed_tars_without_panic() {
        assert!(decode_frames(&[0xFF, 0xFF, 0xFF]).is_err());
        assert!(decode_frames(&[0x0A]).is_err()); // unterminated struct
    }
}
