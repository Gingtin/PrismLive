//! Twitch IRCv3 WebSocket line codec (`PRIVMSG`, `PING`, tags `display-name`/`color`/`bits`).

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use prism_core_types::{DanmakuEvent, DanmakuKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TwitchIrcMessage {
    Ping(String),
    Event(DanmakuEvent),
}

fn unescape_tag_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some(':') => out.push(';'),
                Some('s') => out.push(' '),
                Some('\\') => out.push('\\'),
                Some('r') => out.push('\r'),
                Some('n') => out.push('\n'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn parse_tags(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in raw.split(';') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(k.to_string(), unescape_tag_value(v));
        }
    }
    map
}

fn parse_hex_color(raw: Option<&str>) -> u32 {
    let Some(s) = raw
        .map(str::trim)
        .filter(|s| s.len() == 7 && s.starts_with('#'))
    else {
        return 0xFFFFFF;
    };
    u32::from_str_radix(&s[1..], 16).unwrap_or(0xFFFFFF)
}

/// Encodes the IRCv3 handshake lines to join `channel`.
/// When `login` is `None`, connects anonymously as `justinfan<digits>`.
pub fn encode_join_lines(channel: &str, login: Option<(&str, &str)>) -> Vec<String> {
    let chan = channel.trim().trim_start_matches('#').to_ascii_lowercase();
    let mut lines = vec!["CAP REQ :twitch.tv/tags twitch.tv/commands".to_string()];
    match login {
        Some((nick, oauth_token)) if !nick.trim().is_empty() && !oauth_token.trim().is_empty() => {
            let clean_tok = oauth_token.trim().trim_start_matches("oauth:");
            lines.push(format!("PASS oauth:{clean_tok}"));
            lines.push(format!("NICK {}", nick.trim().to_ascii_lowercase()));
        }
        _ => {
            let anon_num = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| (d.as_millis() % 89999) + 10000)
                .unwrap_or(12345);
            lines.push("PASS SCHMOOPIIE".to_string());
            lines.push(format!("NICK justinfan{anon_num}"));
        }
    }
    lines.push(format!("JOIN #{chan}"));
    lines
}

/// Parses one or more CRLF/LF-delimited Twitch IRCv3 lines.
pub fn parse_irc_lines(payload: &str) -> Vec<TwitchIrcMessage> {
    let mut out = Vec::new();
    for raw_line in payload.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("PING ") {
            out.push(TwitchIrcMessage::Ping(rest.trim().to_string()));
            continue;
        }

        let mut cursor = line;
        let tags = if let Some(after_at) = cursor.strip_prefix('@') {
            match after_at.split_once(' ') {
                Some((tag_str, rest)) => {
                    cursor = rest;
                    parse_tags(tag_str)
                }
                None => continue,
            }
        } else {
            HashMap::new()
        };

        let prefix = if let Some(after_colon) = cursor.strip_prefix(':') {
            match after_colon.split_once(' ') {
                Some((pfx, rest)) => {
                    cursor = rest;
                    Some(pfx)
                }
                None => continue,
            }
        } else {
            None
        };

        let (cmd_part, text) = match cursor.split_once(" :") {
            Some((c, msg)) => (c, msg),
            None => continue,
        };
        let mut cmd_tokens = cmd_part.split_whitespace();
        if cmd_tokens.next() != Some("PRIVMSG") {
            continue;
        }

        let sender = tags
            .get("display-name")
            .filter(|s| !s.is_empty())
            .cloned()
            .or_else(|| {
                prefix
                    .and_then(|p| p.split('!').next())
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
            .unwrap_or_else(|| "viewer".to_string());

        let bits = tags
            .get("bits")
            .and_then(|b| b.parse::<u32>().ok())
            .unwrap_or(0);
        let kind = if bits > 0 {
            DanmakuKind::SuperChat
        } else {
            DanmakuKind::Chat
        };
        let color_rgb = parse_hex_color(tags.get("color").map(String::as_str));
        let timestamp_ms = tags
            .get("tmi-sent-ts")
            .and_then(|t| t.parse::<u64>().ok())
            .unwrap_or(0);

        out.push(TwitchIrcMessage::Event(DanmakuEvent {
            id: timestamp_ms,
            kind,
            sender,
            text: text.to_string(),
            color_rgb,
            repeat_count: 1,
            timestamp_ms,
        }));
    }
    out
}

/// Decodes UTF-8 IRC lines directly into normalized [`DanmakuEvent`]s.
pub fn decode_events(data: &[u8]) -> Vec<DanmakuEvent> {
    let Ok(text) = std::str::from_utf8(data) else {
        return vec![];
    };
    parse_irc_lines(text)
        .into_iter()
        .filter_map(|m| match m {
            TwitchIrcMessage::Event(ev) => Some(ev),
            TwitchIrcMessage::Ping(_) => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_privmsg_bits_color_and_ping() {
        let raw = "PING :tmi.twitch.tv\r\n\
@color=#1E90FF;display-name=TokyoFan;tmi-sent-ts=1700000000123 :tokyofan!tokyofan@tokyofan.tmi.twitch.tv PRIVMSG #tokyodj :Great vinyl set!\r\n\
@bits=500;color=#FFD700;display-name=Supporter;tmi-sent-ts=1700000000456 :supporter!s@s.tmi.twitch.tv PRIVMSG #tokyodj :Cheer500 Keep spinning!\r\n";

        let msgs = parse_irc_lines(raw);
        assert_eq!(msgs.len(), 3);
        assert_eq!(
            msgs[0],
            TwitchIrcMessage::Ping(":tmi.twitch.tv".to_string())
        );
        match &msgs[1] {
            TwitchIrcMessage::Event(ev) => {
                assert_eq!(ev.kind, DanmakuKind::Chat);
                assert_eq!(ev.sender, "TokyoFan");
                assert_eq!(ev.text, "Great vinyl set!");
                assert_eq!(ev.color_rgb, 0x1E90FF);
            }
            other => panic!("unexpected: {other:?}"),
        }
        match &msgs[2] {
            TwitchIrcMessage::Event(ev) => {
                assert_eq!(ev.kind, DanmakuKind::SuperChat);
                assert_eq!(ev.sender, "Supporter");
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn encodes_anonymous_and_authenticated_join_lines() {
        let anon = encode_join_lines("#TokyoDJ", None);
        assert_eq!(anon.len(), 4);
        assert!(anon[2].starts_with("NICK justinfan"));
        assert_eq!(anon[3], "JOIN #tokyodj");

        let auth = encode_join_lines("tokyodj", Some(("UserA", "oauth:secret")));
        assert_eq!(auth[1], "PASS oauth:secret");
        assert_eq!(auth[2], "NICK usera");
    }
}
