use std::collections::{BTreeMap, HashSet};

use prism_core_types::{ContentFilterPolicy, ContentRating};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedM3uPlaylist {
    pub channels: Vec<IptvChannel>,
    #[serde(default)]
    pub epg_urls: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IptvChannel {
    pub id: String,
    pub name: String,
    pub group: String,
    pub logo_url: Option<String>,
    pub tvg_id: Option<String>,
    pub catchup: Option<String>,
    pub catchup_source: Option<String>,
    pub stream_url: String,
    pub content_rating: ContentRating,
}

fn is_supported_iptv_scheme(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("rtp://")
        || lower.starts_with("rtsp://")
        || lower.starts_with("udp://")
        || lower.starts_with("rtmp://")
}

/// Splits an `#EXTINF:` payload into `(attributes_header, display_name)` at the first
/// comma that is NOT enclosed in double or single quotes.
fn split_extinf_meta_and_name(rest: &str) -> (&str, &str) {
    let mut in_quote: Option<u8> = None;
    for (idx, &b) in rest.as_bytes().iter().enumerate() {
        match in_quote {
            Some(q) if b == q => in_quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => in_quote = Some(b),
            None if b == b',' => return (&rest[..idx], rest[idx + 1..].trim()),
            None => {}
        }
    }
    (rest, "")
}

/// Parses `key="value"` and `key='value'` attributes from an `#EXTINF` header without regex overhead.
fn parse_extinf_attrs(header: &str) -> BTreeMap<String, String> {
    let mut attrs = BTreeMap::new();
    let bytes = header.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t' || bytes[i] == b',') {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len()
            && bytes[i] != b'='
            && bytes[i] != b' '
            && bytes[i] != b'\t'
            && bytes[i] != b','
        {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            while i < bytes.len() && bytes[i] != b' ' && bytes[i] != b'\t' {
                i += 1;
            }
            continue;
        }
        let key = header[key_start..i].trim().to_ascii_lowercase();
        i += 1; // skip '='
        if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
            let quote = bytes[i];
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let val = header[val_start..i].trim().to_string();
            if !key.is_empty() && !val.is_empty() {
                attrs.insert(key, val);
            }
            if i < bytes.len() {
                i += 1; // skip closing quote
            }
        }
    }
    attrs
}

fn infer_channel_rating(
    group: &str,
    name: &str,
    attrs: &BTreeMap<String, String>,
) -> ContentRating {
    if let Some(r) = attrs.get("rating").or_else(|| attrs.get("nsfw")) {
        let low = r.to_ascii_lowercase();
        if low == "nsfw" || low == "18+" || low == "adult" || low == "true" || low == "1" {
            return ContentRating::Nsfw;
        }
        if low == "mature" || low == "16+" {
            return ContentRating::Mature;
        }
    }
    let combined = format!(
        "{} {}",
        group.to_ascii_lowercase(),
        name.to_ascii_lowercase()
    );
    if combined.contains("nsfw") || combined.contains("18+") || combined.contains("adult") {
        ContentRating::Nsfw
    } else {
        ContentRating::General
    }
}

/// Parses an M3U / M3U8 playlist into deduplicated `IptvChannel` records and header EPG URLs.
pub fn parse_m3u_playlist(input: &str) -> ParsedM3uPlaylist {
    let mut channels = Vec::new();
    let mut epg_urls = Vec::new();
    let mut seen_epg_urls: HashSet<String> = HashSet::new();
    let mut seen_urls: HashSet<String> = HashSet::new();

    let mut pending_meta: Option<(String, BTreeMap<String, String>)> = None;
    let mut current_group_override: Option<String> = None;

    for raw_line in input.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTM3U") {
            let hdr_attrs = parse_extinf_attrs(rest);
            for key in ["x-tvg-url", "url-tvg", "tvg-url"] {
                if let Some(raw_epg) = hdr_attrs.get(key) {
                    for part in raw_epg.split(',') {
                        let candidate = part.trim();
                        let low = candidate.to_ascii_lowercase();
                        if (low.starts_with("http://") || low.starts_with("https://"))
                            && seen_epg_urls.insert(candidate.to_string())
                        {
                            epg_urls.push(candidate.to_string());
                        }
                    }
                }
            }
            continue;
        }

        if let Some(rest) = line.strip_prefix("#EXTGRP:") {
            let g = rest.trim();
            if !g.is_empty() {
                current_group_override = Some(g.to_string());
            }
            continue;
        }

        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let (meta_part, display_name) = split_extinf_meta_and_name(rest);
            let attrs = parse_extinf_attrs(meta_part);
            pending_meta = Some((display_name.to_string(), attrs));
            continue;
        }

        if line.starts_with('#') {
            continue;
        }

        if !is_supported_iptv_scheme(line) {
            pending_meta = None;
            continue;
        }

        if !seen_urls.insert(line.to_string()) {
            pending_meta = None;
            continue;
        }

        let (raw_name, attrs) = pending_meta.take().unwrap_or_default();
        let name = if !raw_name.is_empty() {
            raw_name
        } else if let Some(tvg_name) = attrs.get("tvg-name") {
            tvg_name.clone()
        } else {
            format!("Channel {}", channels.len() + 1)
        };

        let group = attrs
            .get("group-title")
            .cloned()
            .or_else(|| current_group_override.clone())
            .unwrap_or_else(|| "默认频道".to_string());

        let tvg_id = attrs.get("tvg-id").cloned();
        let id = tvg_id
            .clone()
            .unwrap_or_else(|| format!("ch_{}", channels.len() + 1));
        let content_rating = infer_channel_rating(&group, &name, &attrs);

        channels.push(IptvChannel {
            id,
            name,
            group,
            logo_url: attrs.get("tvg-logo").cloned(),
            tvg_id,
            catchup: attrs.get("catchup").cloned(),
            catchup_source: attrs.get("catchup-source").cloned(),
            stream_url: line.to_string(),
            content_rating,
        });
    }

    ParsedM3uPlaylist { channels, epg_urls }
}

/// Parses an M3U / M3U8 playlist into deduplicated `IptvChannel` records.
pub fn parse_m3u(input: &str) -> Vec<IptvChannel> {
    parse_m3u_playlist(input).channels
}

/// Filters parsed channels using the active `ContentFilterPolicy` and TV-mode flag.
pub fn filter_channels(
    channels: Vec<IptvChannel>,
    policy: &ContentFilterPolicy,
    is_tv_mode: bool,
) -> Vec<IptvChannel> {
    channels
        .into_iter()
        .filter(|ch| policy.allows(ch.content_rating, is_tv_mode))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_m3u_attributes_rtp_and_filters_nsfw() {
        let sample = r#"
#EXTM3U
#EXTINF:-1 tvg-id="cctv1" tvg-name="CCTV-1" tvg-logo="https://img.example/cctv1.png" group-title="央视",CCTV-1 综合
rtp://239.0.0.1:5000
#EXTINF:-1 tvg-id="cctv1" group-title="央视",CCTV-1 重复
rtp://239.0.0.1:5000
#EXTINF:-1 tvg-id="priv1" group-title="Private" rating="nsfw",Self Test Stream
https://example.com/private.m3u8
"#;

        let all = parse_m3u(sample);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, "CCTV-1 综合");
        assert_eq!(all[0].group, "央视");
        assert_eq!(all[0].stream_url, "rtp://239.0.0.1:5000");
        assert_eq!(all[1].content_rating, ContentRating::Nsfw);

        let default_visible = filter_channels(all.clone(), &ContentFilterPolicy::default(), false);
        assert_eq!(default_visible.len(), 1);

        let opted_in = ContentFilterPolicy {
            allow_nsfw: true,
            ..ContentFilterPolicy::default()
        };
        assert_eq!(filter_channels(all.clone(), &opted_in, false).len(), 2);
        // TV safe lock still hides NSFW on living-room TV
        assert_eq!(filter_channels(all, &opted_in, true).len(), 1);
    }

    #[test]
    fn handles_commas_in_quoted_attrs_display_names_single_quotes_and_bom_crlf() {
        let sample = "\u{feff}#EXTM3U\r\n\
#EXTINF:-1 tvg-id='ch_music' group-title=\"Music, Dance & Stage\",MTV Live, 1080p, 60fps\r\n\
https://cdn.example/mtv.m3u8\r\n\
#EXTINF:-1 tvg-name='Fallback Name' group-title='News, World',\r\n\
rtsp://10.0.0.1/news\r\n\
#EXTINF:-1 group-title=\"Broken, No Comma\"\r\n\
https://cdn.example/nocomma.m3u8\r\n";

        let channels = parse_m3u(sample);
        assert_eq!(channels.len(), 3);

        assert_eq!(channels[0].id, "ch_music");
        assert_eq!(channels[0].group, "Music, Dance & Stage");
        assert_eq!(channels[0].name, "MTV Live, 1080p, 60fps");

        assert_eq!(channels[1].group, "News, World");
        assert_eq!(channels[1].name, "Fallback Name");

        assert_eq!(channels[2].group, "Broken, No Comma");
        assert_eq!(channels[2].name, "Channel 3");
    }

    #[test]
    fn extracts_extm3u_header_x_tvg_url_and_url_tvg() {
        let sample = r#"#EXTM3U x-tvg-url="https://epg.example.com/guide.xml.gz, https://backup.example.com/epg.xml" url-tvg='https://epg.example.com/guide.xml.gz,https://third.example.com/tv.xml'
#EXTINF:-1 tvg-id="cctv5" group-title="体育",CCTV-5 体育
https://live.example.com/cctv5.m3u8
"#;
        let parsed = parse_m3u_playlist(sample);
        assert_eq!(parsed.channels.len(), 1);
        assert_eq!(
            parsed.epg_urls,
            vec![
                "https://epg.example.com/guide.xml.gz".to_string(),
                "https://backup.example.com/epg.xml".to_string(),
                "https://third.example.com/tv.xml".to_string(),
            ]
        );
    }
}
