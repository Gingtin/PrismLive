//! Lightweight XMLTV EPG parser and current/next programme lookup index.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpgProgramme {
    pub channel_id: String,
    pub title: String,
    pub description: Option<String>,
    /// Start timestamp in compact UTC/local comparable digits (`YYYYMMDDHHMMSS`).
    pub start_key: u64,
    pub stop_key: u64,
}

#[derive(Debug, Default, Clone)]
pub struct EpgIndex {
    by_channel: HashMap<String, Vec<EpgProgramme>>,
}

impl EpgIndex {
    pub fn from_programmes(programmes: Vec<EpgProgramme>) -> Self {
        let mut by_channel: HashMap<String, Vec<EpgProgramme>> = HashMap::new();
        for prog in programmes {
            by_channel
                .entry(prog.channel_id.clone())
                .or_default()
                .push(prog);
        }
        for list in by_channel.values_mut() {
            list.sort_by_key(|p| p.start_key);
        }
        Self { by_channel }
    }

    /// Returns `(current_programme, next_programme)` for `channel_id` at `now_key` (`YYYYMMDDHHMMSS`).
    pub fn now_and_next(
        &self,
        channel_id: &str,
        now_key: u64,
    ) -> (Option<&EpgProgramme>, Option<&EpgProgramme>) {
        let Some(list) = self.by_channel.get(channel_id) else {
            return (None, None);
        };
        for (idx, prog) in list.iter().enumerate() {
            if prog.start_key <= now_key && now_key < prog.stop_key {
                return (Some(prog), list.get(idx + 1));
            }
            if prog.start_key > now_key {
                return (None, Some(prog));
            }
        }
        (None, None)
    }

    pub fn channel_count(&self) -> usize {
        self.by_channel.len()
    }
}

fn parse_xmltv_timestamp_key(raw: &str) -> Option<u64> {
    let digits: String = raw
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .take(14)
        .collect();
    if digits.len() < 12 {
        return None;
    }
    let padded = if digits.len() == 12 {
        format!("{digits}00")
    } else {
        digits
    };
    padded.parse::<u64>().ok()
}

/// Extracts an XML attribute value (`name="value"` or `name='value'`) with word-boundary validation.
fn extract_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let name_bytes = name.as_bytes();
    let mut pos = 0usize;

    while let Some(rel) = tag[pos..].find(name) {
        let abs = pos + rel;
        let before_ok = abs > 0 && bytes[abs - 1].is_ascii_whitespace();
        let after_name = abs + name_bytes.len();
        if before_ok && after_name < bytes.len() {
            let mut eq_pos = after_name;
            while eq_pos < bytes.len() && bytes[eq_pos].is_ascii_whitespace() {
                eq_pos += 1;
            }
            if eq_pos < bytes.len() && bytes[eq_pos] == b'=' {
                let mut val_start = eq_pos + 1;
                while val_start < bytes.len() && bytes[val_start].is_ascii_whitespace() {
                    val_start += 1;
                }
                if val_start < bytes.len()
                    && (bytes[val_start] == b'"' || bytes[val_start] == b'\'')
                {
                    let quote = bytes[val_start] as char;
                    let inner_start = val_start + 1;
                    if let Some(end_rel) = tag[inner_start..].find(quote) {
                        return Some(&tag[inner_start..inner_start + end_rel]);
                    }
                }
            }
        }
        pos = abs + 1;
    }
    None
}

fn decode_xml_text(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed
        .strip_prefix("<![CDATA[")
        .and_then(|s| s.strip_suffix("]]>"))
    {
        return inner.trim().to_string();
    }
    trimmed
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Extracts the inner text of `<tag_name ...>...</tag_name>` with tag-name boundary checks,
/// skipping self-closing tags (`<tag_name .../>`) and unwrapping `<![CDATA[...]]>`.
fn extract_inner_tag(block: &str, tag_name: &str) -> Option<String> {
    let open_prefix = format!("<{tag_name}");
    let close_tag = format!("</{tag_name}>");
    let mut cursor = block;

    while let Some(open_pos) = cursor.find(&open_prefix) {
        let after_open = &cursor[open_pos..];
        let after_name_idx = open_prefix.len();
        let next_byte = after_open.as_bytes().get(after_name_idx).copied();
        let boundary_ok = matches!(
            next_byte,
            Some(b'>') | Some(b'/') | Some(b' ') | Some(b'\t') | Some(b'\r') | Some(b'\n')
        );
        if !boundary_ok {
            cursor = &after_open[after_name_idx..];
            continue;
        }

        let gt = after_open.find('>')?;
        let open_tag_slice = &after_open[..gt];
        if open_tag_slice.trim_end().ends_with('/') {
            // Self-closing tag such as `<desc/>`: skip and continue searching.
            cursor = &after_open[gt + 1..];
            continue;
        }

        let content_start = &after_open[gt + 1..];
        let end = content_start.find(&close_tag)?;
        let decoded = decode_xml_text(&content_start[..end]);
        return if decoded.is_empty() {
            None
        } else {
            Some(decoded)
        };
    }

    None
}

/// Parses XMLTV `<programme>` blocks into an `EpgIndex`.
pub fn parse_xmltv(xml: &str) -> EpgIndex {
    let mut programmes = Vec::new();
    let mut cursor = xml;

    while let Some(start_idx) = cursor.find("<programme") {
        let rest = &cursor[start_idx..];
        let after_name = rest.as_bytes().get("<programme".len()).copied();
        if !matches!(
            after_name,
            Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\r') | Some(b'\n')
        ) {
            cursor = &rest["<programme".len()..];
            continue;
        }

        let Some(end_idx) = rest.find("</programme>") else {
            break;
        };
        let block = &rest[..end_idx];
        cursor = &rest[end_idx + "</programme>".len()..];

        let Some(tag_end) = block.find('>') else {
            continue;
        };
        let open_tag = &block[..tag_end];

        let (Some(channel_id), Some(start_raw), Some(stop_raw)) = (
            extract_attr(open_tag, "channel"),
            extract_attr(open_tag, "start"),
            extract_attr(open_tag, "stop"),
        ) else {
            continue;
        };

        let (Some(start_key), Some(stop_key)) = (
            parse_xmltv_timestamp_key(start_raw),
            parse_xmltv_timestamp_key(stop_raw),
        ) else {
            continue;
        };

        let Some(title) = extract_inner_tag(block, "title") else {
            continue;
        };
        let description = extract_inner_tag(block, "desc");

        programmes.push(EpgProgramme {
            channel_id: channel_id.to_string(),
            title,
            description,
            start_key,
            stop_key,
        });
    }

    EpgIndex::from_programmes(programmes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_xmltv_and_resolves_now_and_next() {
        let xml = r#"
<tv>
  <programme start="20261220190000 +0800" stop="20261220193000 +0800" channel="cctv1">
    <title lang="zh">新闻联播</title>
    <desc>每日新闻</desc>
  </programme>
  <programme start="20261220193000 +0800" stop="20261220200000 +0800" channel="cctv1">
    <title lang="zh">天气预报 &amp; 焦点访谈</title>
  </programme>
</tv>
"#;

        let idx = parse_xmltv(xml);
        assert_eq!(idx.channel_count(), 1);
        let (now, next) = idx.now_and_next("cctv1", 20261220191500);
        assert_eq!(now.unwrap().title, "新闻联播");
        assert_eq!(next.unwrap().title, "天气预报 & 焦点访谈");
    }

    #[test]
    fn handles_single_quotes_cdata_apos_self_closing_and_attr_boundaries() {
        let xml = r#"
<tv>
  <programme xstart="19990101000000" start='20261220200000 +0800' stop='20261220210000 +0800' subchannel="wrong" channel='music_hd'>
    <title2>Decoy</title2>
    <title lang='en'><![CDATA[Rock & Roll <Live>]]></title>
    <desc/>
    <desc>It&apos;s an acoustic session &amp; Q&amp;A</desc>
  </programme>
  <programme start="202612202100" stop="bad" channel="broken">
    <title>Should Skip</title>
  </programme>
</tv>
"#;

        let idx = parse_xmltv(xml);
        assert_eq!(idx.channel_count(), 1);
        let (now, next) = idx.now_and_next("music_hd", 20261220203000);
        let prog = now.unwrap();
        assert_eq!(prog.title, "Rock & Roll <Live>");
        assert_eq!(
            prog.description.as_deref(),
            Some("It's an acoustic session & Q&A")
        );
        assert!(next.is_none());
    }
}
