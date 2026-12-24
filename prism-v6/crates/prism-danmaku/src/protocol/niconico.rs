//! niconico NDGR comment server codec (varint length-delimited protobuf HTTP stream).

use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};

use crate::protocol::wire::{now_ms, read_varint, ProtoMsg, ProtoVal, WIRE_LEN_DELIM};

pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct NiconicoWindow {
    pub uri: String,
    pub from_secs: i64,
    pub until_secs: i64,
}

#[derive(Debug, Clone)]
pub enum NiconicoViewEntry {
    Segment(NiconicoWindow),
    Next(u64),
    Other,
}

pub struct DelimitedReader {
    buf: Vec<u8>,
}

impl DelimitedReader {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn push(&mut self, chunk: &[u8]) -> PrismResult<Vec<Vec<u8>>> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        let mut offset = 0usize;
        while offset < self.buf.len() {
            let mut cursor = offset;
            let len_res = read_varint(&self.buf, &mut cursor);
            let len = match len_res {
                Ok(v) => v,
                Err(_) if self.buf.len() - offset < 10 => break,
                Err(e) => return Err(e),
            };
            let len_usize = usize::try_from(len).map_err(|_| PrismError::Parse {
                platform: "niconico".to_string(),
                message: "ndgr message length overflow".to_string(),
            })?;
            if len_usize > MAX_MESSAGE_BYTES {
                return Err(PrismError::Parse {
                    platform: "niconico".to_string(),
                    message: format!("ndgr message exceeds {MAX_MESSAGE_BYTES} bytes"),
                });
            }
            let Some(end) = cursor.checked_add(len_usize) else {
                return Err(PrismError::Parse {
                    platform: "niconico".to_string(),
                    message: "ndgr length overflow".to_string(),
                });
            };
            if end > self.buf.len() {
                break;
            }
            out.push(self.buf[cursor..end].to_vec());
            offset = end;
        }
        if offset > 0 {
            self.buf.drain(0..offset);
        }
        Ok(out)
    }
}

impl Default for DelimitedReader {
    fn default() -> Self {
        Self::new()
    }
}

pub fn is_comment_server(raw_url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw_url) else {
        return false;
    };
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    parsed.scheme() == "https"
        && (host == "nicovideo.jp" || host.ends_with(".nicovideo.jp"))
        && parsed.username().is_empty()
        && parsed.port().is_none()
        && parsed.fragment().is_none()
}

pub fn view_url(base_view: &str, at: &str) -> String {
    if let Ok(mut parsed) = url::Url::parse(base_view) {
        let kept: Vec<(String, String)> = parsed
            .query_pairs()
            .filter(|(k, _)| k != "at")
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        parsed.query_pairs_mut().clear();
        for (k, v) in kept {
            parsed.query_pairs_mut().append_pair(&k, &v);
        }
        parsed.query_pairs_mut().append_pair("at", at);
        parsed.to_string()
    } else {
        format!("{base_view}?at={at}")
    }
}

pub fn parse_view_entry(bytes: &[u8]) -> PrismResult<NiconicoViewEntry> {
    let msg = ProtoMsg::decode(bytes)?;
    let kind = msg.fields.iter().rev().find_map(|f| {
        if matches!(f.val, ProtoVal::Bytes(_)) && matches!(f.number, 1..=4) {
            Some(f.number)
        } else {
            None
        }
    });
    match kind {
        Some(1) => {
            if let Some(seg) = msg.message(1) {
                let from_secs = seg.message(1).and_then(|t| t.uint(1)).unwrap_or(0) as i64;
                let until_secs = seg.message(2).and_then(|t| t.uint(1)).unwrap_or(0) as i64;
                let uri = seg.string(3).unwrap_or_default().trim().to_string();
                if is_comment_server(&uri) {
                    return Ok(NiconicoViewEntry::Segment(NiconicoWindow {
                        uri,
                        from_secs,
                        until_secs,
                    }));
                }
            }
            Ok(NiconicoViewEntry::Other)
        }
        Some(4) => {
            if let Some(next_at) = msg.message(4).and_then(|n| n.uint(1)).filter(|&v| v > 0) {
                return Ok(NiconicoViewEntry::Next(next_at));
            }
            Ok(NiconicoViewEntry::Other)
        }
        _ => Ok(NiconicoViewEntry::Other),
    }
}

const NAMED_COLORS: [u32; 20] = [
    0xFFFFFF, 0xFF0000, 0xFF8080, 0xFFC000, 0xFFFF00, 0x00FF00, 0x00FFFF, 0x0000FF, 0xC000FF,
    0x000000, 0xCCCC99, 0xCC0033, 0xFF33CC, 0xFF6600, 0x999900, 0x00CC66, 0x00CCCC, 0x3399FF,
    0x6633CC, 0x666666,
];

fn modifier_color(m: Option<ProtoMsg<'_>>) -> u32 {
    let Some(modifier) = m else {
        return 0xFFFFFF;
    };
    for f in modifier.fields.iter().rev() {
        match (f.number, &f.val) {
            (3, ProtoVal::Varint(idx)) => {
                return NAMED_COLORS.get(*idx as usize).copied().unwrap_or(0xFFFFFF);
            }
            (4, ProtoVal::Bytes(b)) => {
                if let Ok(rgb) = ProtoMsg::decode(b) {
                    let r = (rgb.uint(1).unwrap_or(0) & 0xff) as u32;
                    let g = (rgb.uint(2).unwrap_or(0) & 0xff) as u32;
                    let bl = (rgb.uint(3).unwrap_or(0) & 0xff) as u32;
                    return (r << 16) | (g << 8) | bl;
                }
            }
            _ => {}
        }
    }
    0xFFFFFF
}

fn meta_timestamp_ms(meta: Option<&ProtoMsg<'_>>) -> u64 {
    meta.and_then(|m| m.message(2))
        .and_then(|t| t.uint(1))
        .filter(|&s| s > 0)
        .map(|s| s.saturating_mul(1000))
        .unwrap_or_else(now_ms)
}

pub fn decode_chunked_message(bytes: &[u8]) -> PrismResult<(Vec<DanmakuEvent>, bool)> {
    let chunk = ProtoMsg::decode(bytes)?;
    let meta = chunk.message(1);
    let ts = meta_timestamp_ms(meta.as_ref());
    let payload_kind = chunk
        .fields
        .iter()
        .rev()
        .find_map(|f| match (&f.val, f.number) {
            (ProtoVal::Bytes(_), 2 | 4) => Some(f.number),
            (ProtoVal::Varint(_), 5) => Some(5),
            _ => None,
        });
    let mut events = Vec::new();
    let mut ended = false;
    match payload_kind {
        Some(2) => {
            if let Some(data) = chunk.message(2) {
                let kind = data.fields.iter().rev().find_map(|f| {
                    if matches!(f.val, ProtoVal::Bytes(_))
                        && matches!(
                            f.number,
                            1 | 7 | 8 | 9 | 13 | 17 | 18 | 19 | 20 | 22 | 23 | 24 | 25 | 26
                        )
                    {
                        Some(f.number)
                    } else {
                        None
                    }
                });
                match kind {
                    Some(1) | Some(20) => {
                        let k = kind.unwrap_or(1);
                        if let Some(chat) = data.message(k) {
                            let text = chat.string(1).unwrap_or_default().trim().to_string();
                            if !text.is_empty() {
                                events.push(DanmakuEvent {
                                    id: 0,
                                    kind: DanmakuKind::Chat,
                                    sender: chat.string(2).unwrap_or_default().trim().to_string(),
                                    text,
                                    color_rgb: modifier_color(chat.message(7)),
                                    repeat_count: 1,
                                    timestamp_ms: ts,
                                });
                            }
                        }
                    }
                    Some(8) => {
                        if let Some(gift) = data.message(8) {
                            let name = gift.string(6).unwrap_or_default().trim().to_string();
                            let item_id = gift.string(1).unwrap_or_default().trim().to_string();
                            let point = gift.uint(4).unwrap_or(0);
                            let label = if name.is_empty() { item_id } else { name };
                            if !label.is_empty() {
                                events.push(DanmakuEvent {
                                    id: 0,
                                    kind: DanmakuKind::Gift,
                                    sender: gift.string(3).unwrap_or_default().trim().to_string(),
                                    text: format!("{label} ×1 ({point}pt)"),
                                    color_rgb: 0xFFD700,
                                    repeat_count: 1,
                                    timestamp_ms: ts,
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Some(4) => {
            if let Some(state) = chunk.message(4) {
                if let Some(op) = state
                    .message(4)
                    .and_then(|m| m.message(1))
                    .and_then(|d| d.message(1))
                {
                    let text = op.string(1).unwrap_or_default().trim().to_string();
                    if !text.is_empty() {
                        events.push(DanmakuEvent {
                            id: 0,
                            kind: DanmakuKind::System,
                            sender: op.string(2).unwrap_or_default().trim().to_string(),
                            text,
                            color_rgb: modifier_color(op.message(3)),
                            repeat_count: 1,
                            timestamp_ms: ts,
                        });
                    }
                }
                if state.message(9).and_then(|p| p.uint(1)) == Some(1) {
                    ended = true;
                    events.push(DanmakuEvent {
                        id: 0,
                        kind: DanmakuKind::System,
                        sender: String::new(),
                        text: "この番組は終了しました".to_string(),
                        color_rgb: 0xFFFFFF,
                        repeat_count: 1,
                        timestamp_ms: ts,
                    });
                }
            }
        }
        _ => {}
    }
    let _ = WIRE_LEN_DELIM;
    Ok((events, ended))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::wire::ProtoWriter;

    #[test]
    fn decodes_ndgr_delimited_view_and_chat() {
        assert!(is_comment_server(
            "https://mpn.live.nicovideo.jp/api/view/v4/1"
        ));
        assert!(!is_comment_server("https://evil.example/api"));

        let mut chat = ProtoWriter::new();
        chat.write_string(1, "わこつ");
        chat.write_string(2, "視聴者");
        let mut msg = ProtoWriter::new();
        msg.write_bytes(1, &chat.into_bytes());
        let mut chunk = ProtoWriter::new();
        chunk.write_bytes(2, &msg.into_bytes());
        let raw = chunk.into_bytes();

        let mut framed = ProtoWriter::new();
        framed.raw_varint(raw.len() as u64);
        framed.buf.extend_from_slice(&raw);
        let bytes = framed.into_bytes();

        let mut reader = DelimitedReader::new();
        assert!(reader.push(&bytes[..2]).unwrap().is_empty());
        let msgs = reader.push(&bytes[2..]).unwrap();
        assert_eq!(msgs.len(), 1);
        let (evs, ended) = decode_chunked_message(&msgs[0]).unwrap();
        assert!(!ended);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].text, "わこつ");
    }
}
