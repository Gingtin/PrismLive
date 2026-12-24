//! SOOP (formerly AfreecaTV) binary-framed chat protocol codec.
//!
//! Header: `ESC TAB` (2B) + 4-digit decimal service + 6-digit UTF-8 byte length + `00` (2B).
//! Body fields are separated by form-feed (`0x0C`). Client sends text frames; server replies binary.

use prism_core_types::{DanmakuEvent, DanmakuKind};

pub const HEADER_LEN: usize = 14;
pub const SERVICE_CHAT: u32 = 5;
pub const SERVICE_BALLOON: u32 = 18;
pub const SERVICE_RELAYED_BALLOON: u32 = 33;
pub const SERVICE_AD_BALLOON: u32 = 87;
pub const SERVICE_SUBSCRIPTION: u32 = 91;
pub const SERVICE_SUBSCRIPTION_MONTHS: u32 = 93;
pub const SERVICE_VIDEO_BALLOON: u32 = 105;

pub const LOGIN_PACKET: &str = "\x1b\t000100000600\x0c\x0c\x0c16\x0c";
pub const HEARTBEAT_PACKET: &str = "\x1b\t000000000100\x0c";

pub fn encode_join(chat_no: &str) -> String {
    let body_len = chat_no.len() + 6;
    format!("\x1b\t0002{body_len:06}00\x0c{chat_no}\x0c\x0c\x0c\x0c\x0c")
}

pub fn decode_events(frame: &[u8]) -> Vec<DanmakuEvent> {
    let mut events = Vec::new();
    let mut offset = 0usize;
    while offset + HEADER_LEN <= frame.len() {
        if frame[offset] != 0x1b || frame[offset + 1] != 0x09 {
            break;
        }
        let Ok(svc_str) = std::str::from_utf8(&frame[offset + 2..offset + 6]) else {
            break;
        };
        let Ok(len_str) = std::str::from_utf8(&frame[offset + 6..offset + 12]) else {
            break;
        };
        let (Ok(service), Ok(body_len)) = (svc_str.parse::<u32>(), len_str.parse::<usize>()) else {
            break;
        };
        let body_start = offset + HEADER_LEN;
        let Some(end) = body_start.checked_add(body_len) else {
            break;
        };
        if end > frame.len() {
            break;
        }
        let body = &frame[body_start..end];
        match service {
            SERVICE_CHAT => {
                if let Some(ev) = parse_chat(body) {
                    events.push(ev);
                }
            }
            SERVICE_BALLOON
            | SERVICE_RELAYED_BALLOON
            | SERVICE_AD_BALLOON
            | SERVICE_VIDEO_BALLOON => {
                if let Some(ev) = parse_balloon(service, body) {
                    events.push(ev);
                }
            }
            SERVICE_SUBSCRIPTION | SERVICE_SUBSCRIPTION_MONTHS => {
                if let Some(ev) = parse_subscription(service, body) {
                    events.push(ev);
                }
            }
            _ => {}
        }
        offset = end;
    }
    events
}

fn split_fields(body: &[u8]) -> Vec<String> {
    body.split(|b| *b == 0x0c)
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect()
}

fn parse_chat(body: &[u8]) -> Option<DanmakuEvent> {
    let fields = split_fields(body);
    if fields.len() <= 6 {
        return None;
    }
    let text = fields[1].trim();
    let nick = fields[6].trim();
    if text.is_empty() || nick.is_empty() {
        return None;
    }
    Some(DanmakuEvent {
        id: 0,
        kind: DanmakuKind::Chat,
        sender: nick.to_string(),
        text: text.to_string(),
        color_rgb: 0xFFFFFF,
        repeat_count: 1,
        timestamp_ms: 0,
    })
}

fn parse_balloon(service: u32, body: &[u8]) -> Option<DanmakuEvent> {
    let raw = split_fields(body);
    let fields = if raw.is_empty() { &raw[..] } else { &raw[1..] };
    let at = |i: usize| fields.get(i).map(|s| s.trim()).unwrap_or("");
    let (sender_id, nick, count_str, label) = match service {
        SERVICE_BALLOON => (at(1), at(2), at(3), "별풍선"),
        SERVICE_RELAYED_BALLOON => (at(3), at(4), at(5), "별풍선"),
        SERVICE_VIDEO_BALLOON => (at(2), at(3), at(4), "영상풍선"),
        SERVICE_AD_BALLOON => (at(2), at(3), at(9), "애드벌룬"),
        _ => return None,
    };
    let count = count_str.parse::<u32>().ok().filter(|c| *c > 0)?;
    if sender_id.is_empty() || nick.is_empty() {
        return None;
    }
    Some(DanmakuEvent {
        id: 0,
        kind: DanmakuKind::Gift,
        sender: nick.to_string(),
        text: format!("{label} x{count}"),
        color_rgb: 0x62B0FF,
        repeat_count: count,
        timestamp_ms: 0,
    })
}

fn parse_subscription(service: u32, body: &[u8]) -> Option<DanmakuEvent> {
    let raw = split_fields(body);
    let fields = if raw.is_empty() { &raw[..] } else { &raw[1..] };
    let at = |i: usize| fields.get(i).map(|s| s.trim()).unwrap_or("");
    let (sender_id, nick, months) = match service {
        SERVICE_SUBSCRIPTION => (at(2), at(3), None),
        SERVICE_SUBSCRIPTION_MONTHS => (
            at(1),
            at(2),
            at(6)
                .parse::<u32>()
                .ok()
                .or_else(|| at(3).parse::<u32>().ok()),
        ),
        _ => return None,
    };
    if sender_id.is_empty() || nick.is_empty() {
        return None;
    }
    let text = match months.filter(|m| *m > 0) {
        Some(m) => format!("{nick} subscribed ({m} mo)"),
        None => format!("{nick} subscribed"),
    };
    Some(DanmakuEvent {
        id: 0,
        kind: DanmakuKind::System,
        sender: nick.to_string(),
        text,
        color_rgb: 0xFFFFFF,
        repeat_count: 1,
        timestamp_ms: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(service: u32, body: &[u8]) -> Vec<u8> {
        let mut out = format!("\x1b\t{service:04}{:06}00", body.len()).into_bytes();
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn decodes_chat_balloon_and_truncated_tail() {
        let chat_body = b"\x0cSOOP chat!\x0cuser1(2)\x0c0\x0c0\x0c0\x0cNickA\x0c0";
        let balloon_body = b"\x0cbj\x0csender1\x0cBigFan\x0c100\x0c0\x0c0\x0c0\x0c0\x0c0\x0c0\x0c0";
        let mut frame = pack(SERVICE_CHAT, chat_body);
        frame.extend_from_slice(&pack(SERVICE_BALLOON, balloon_body));
        frame.extend_from_slice(b"\x1b\t000599999900short"); // truncated tail stops cleanly
        let evs = decode_events(&frame);
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].sender, "NickA");
        assert_eq!(evs[0].text, "SOOP chat!");
        assert_eq!(evs[1].kind, DanmakuKind::Gift);
        assert_eq!(evs[1].repeat_count, 100);
    }

    #[test]
    fn join_packet_counts_utf8_byte_length() {
        let pkt = encode_join("123456");
        assert!(pkt.starts_with("\x1b\t000200001200\x0c123456"));
    }
}
