//! HLS master playlist (`#EXTM3U` / `#EXT-X-STREAM-INF`) variant parser
//! shared by Twitch Usher and YouTube live adapters.

use std::collections::BTreeMap;

use prism_core_types::{PlayLine, PlayQuality, PrismError, PrismResult, StreamFormat};
use url::Url;

fn parse_attributes(raw: &str) -> BTreeMap<String, String> {
    let mut attrs = BTreeMap::new();
    let bytes = raw.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        while i < bytes.len() && matches!(bytes.get(i), Some(b' ' | b'\t' | b',')) {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && !matches!(bytes.get(i), Some(b'=' | b',')) {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes.get(i) != Some(&b'=') {
            continue;
        }
        let key = raw[key_start..i].trim().to_ascii_uppercase();
        i += 1; // skip '='
        let val = if bytes.get(i) == Some(&b'"') {
            i += 1;
            let start = i;
            while i < bytes.len() && bytes.get(i) != Some(&b'"') {
                i += 1;
            }
            let s = raw[start..i].to_string();
            if i < bytes.len() {
                i += 1; // skip closing quote
            }
            s
        } else {
            let start = i;
            while i < bytes.len() && bytes.get(i) != Some(&b',') {
                i += 1;
            }
            raw[start..i].trim().to_string()
        };
        if !key.is_empty() {
            attrs.insert(key, val);
        }
    }

    attrs
}

/// Maps an HLS `CODECS` attribute string to canonical video codec names (`avc`/`hevc`/`av1`).
pub fn extract_video_codec(codecs: &str) -> Option<String> {
    for part in codecs.to_ascii_lowercase().split(',') {
        let name = part.trim().split('.').next().unwrap_or("");
        match name {
            "avc1" | "avc3" => return Some("avc".to_string()),
            "hvc1" | "hev1" => return Some("hevc".to_string()),
            "av01" => return Some("av1".to_string()),
            _ => {}
        }
    }
    None
}

fn parse_resolution_height(resolution: &str) -> u32 {
    resolution
        .split_once('x')
        .or_else(|| resolution.split_once('X'))
        .and_then(|(_, h)| h.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

fn quality_label(height: u32, fps: f64, bandwidth: u64, is_source: bool) -> String {
    if height > 0 {
        let fps_suffix = if fps >= 45.0 {
            format!("{}", fps.round() as u32)
        } else {
            String::new()
        };
        if is_source {
            format!("{height}P{fps_suffix} (原画)")
        } else {
            format!("{height}P{fps_suffix}")
        }
    } else if is_source {
        "原画".to_string()
    } else if bandwidth > 5_000_000 {
        "1080P".to_string()
    } else if bandwidth > 2_500_000 {
        "720P".to_string()
    } else if bandwidth > 1_000_000 {
        "480P".to_string()
    } else if bandwidth > 500_000 {
        "360P".to_string()
    } else {
        "自动".to_string()
    }
}

/// Parses an HLS master playlist into sorted `(PlayQuality, PlayLine)` pairs,
/// placing `VIDEO="chunked"` (Source) first, then sorting descending by `BANDWIDTH`.
pub fn parse_hls_master_variants(
    playlist: &str,
    master_url: &str,
    headers: &BTreeMap<String, String>,
) -> PrismResult<Vec<(PlayQuality, PlayLine)>> {
    if !playlist.trim_start().starts_with("#EXTM3U") {
        return Err(PrismError::Parse {
            platform: "hls".to_string(),
            message: "master playlist missing #EXTM3U header".to_string(),
        });
    }
    let base = Url::parse(master_url).map_err(|e| PrismError::Parse {
        platform: "hls".to_string(),
        message: format!("invalid master playlist URL: {e}"),
    })?;

    let mut entries: Vec<(i32, u64, PlayQuality, PlayLine)> = Vec::new();
    let mut pending: Option<BTreeMap<String, String>> = None;

    for raw_line in playlist.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            pending = Some(parse_attributes(rest));
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(attrs) = pending.take() else {
            continue;
        };
        let Ok(uri) = base.join(line) else {
            continue;
        };
        if !matches!(uri.scheme(), "http" | "https") {
            continue;
        }

        let bandwidth = attrs
            .get("BANDWIDTH")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        let height = attrs
            .get("RESOLUTION")
            .map(|r| parse_resolution_height(r))
            .unwrap_or(0);
        let fps = attrs
            .get("FRAME-RATE")
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0);
        let video_group = attrs
            .get("VIDEO")
            .map(|v| v.to_ascii_lowercase())
            .unwrap_or_default();
        let is_source = video_group == "chunked";
        let codec = attrs.get("CODECS").and_then(|c| extract_video_codec(c));

        let id = format!("{height}:{}:{bandwidth}:{video_group}", fps.round() as u32);
        let label = quality_label(height, fps, bandwidth, is_source);
        let sort_order = if is_source {
            i32::MAX
        } else {
            i32::try_from(bandwidth.min(i32::MAX as u64)).unwrap_or(i32::MAX - 1)
        };
        let host = uri.host_str().unwrap_or("hls").to_string();

        entries.push((
            sort_order,
            bandwidth,
            PlayQuality {
                id: id.clone(),
                label,
                sort_order,
                codec: codec.clone(),
            },
            PlayLine {
                line_id: format!("{host}|{id}"),
                url: uri.to_string(),
                format: StreamFormat::Hls,
                codec,
                headers: headers.clone(),
                expires_at_ms: None,
            },
        ));
    }

    if entries.is_empty() {
        return Err(PrismError::Parse {
            platform: "hls".to_string(),
            message: "master playlist contains no playable variants".to_string(),
        });
    }

    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    Ok(entries.into_iter().map(|(_, _, q, l)| (q, l)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_twitch_usher_and_relative_youtube_hls_variants() {
        let playlist = r#"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=3200000,RESOLUTION=1280x720,CODECS="avc1.4D401F,mp4a.40.2",VIDEO="720p60",FRAME-RATE=60.000
https://video-edge.ttvnw.net/720p60.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=6500000,RESOLUTION=1920x1080,CODECS="hvc1.1.6.L150.B0,mp4a.40.2",VIDEO="chunked",FRAME-RATE=60.000
chunked/index.m3u8
"#;
        let mut headers = BTreeMap::new();
        headers.insert("origin".to_string(), "https://www.twitch.tv".to_string());
        let variants = parse_hls_master_variants(
            playlist,
            "https://usher.ttvnw.net/api/channel/hls/test.m3u8",
            &headers,
        )
        .unwrap();
        assert_eq!(variants.len(), 2);
        assert!(variants[0].0.label.contains("原画"));
        assert_eq!(variants[0].0.codec.as_deref(), Some("hevc"));
        assert_eq!(
            variants[0].1.url,
            "https://usher.ttvnw.net/api/channel/hls/chunked/index.m3u8"
        );
        assert_eq!(variants[1].0.label, "720P60");
        assert_eq!(variants[1].0.codec.as_deref(), Some("avc"));
    }

    #[test]
    fn rejects_non_m3u_and_empty_variant_playlists() {
        let headers = BTreeMap::new();
        assert!(
            parse_hls_master_variants("<html>error</html>", "https://a.test/m.m3u8", &headers)
                .is_err()
        );
        assert!(parse_hls_master_variants(
            "#EXTM3U\n#EXT-X-VERSION:3\n",
            "https://a.test/m.m3u8",
            &headers
        )
        .is_err());
    }
}
