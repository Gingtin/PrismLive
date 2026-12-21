use std::collections::BTreeMap;

use prism_core_types::{AspectProfile, ContentRating, PrismError, PrismResult, RoomSnapshot};
use serde_json::Value;

use crate::{DomainClassifier, LiveSite};

pub struct YouTubeSite;

impl YouTubeSite {
    /// Normalizes a YouTube live player/video JSON payload (supports 24/7 slow-live,
    /// music concerts, travel walks, and vertical Shorts Live streams).
    pub fn parse_room_json(json_str: &str) -> PrismResult<RoomSnapshot> {
        let root: Value = serde_json::from_str(json_str).map_err(|e| PrismError::Parse {
            platform: "youtube".to_string(),
            message: format!("invalid json: {e}"),
        })?;

        let details = root.get("videoDetails").unwrap_or(&root);

        let room_id = details
            .get("videoId")
            .or_else(|| details.get("channelHandle"))
            .and_then(Value::as_str)
            .ok_or_else(|| PrismError::Parse {
                platform: "youtube".to_string(),
                message: "missing `videoId`/`channelHandle`".to_string(),
            })?
            .to_string();

        let title = details
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let creator_name = details
            .get("author")
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();

        let is_live = details
            .get("isLive")
            .or_else(|| details.get("isLiveNow"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let category = details
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("");

        let mut tags: Vec<String> = details
            .get("keywords")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if !title.is_empty() {
            tags.push(title.clone());
        }

        let domain = DomainClassifier::classify(category, &tags);

        let is_vertical = details
            .get("isVertical")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let aspect = if is_vertical {
            AspectProfile::Portrait9x16
        } else {
            AspectProfile::Landscape16x9
        };

        Ok(RoomSnapshot {
            platform_id: "youtube".to_string(),
            room_id,
            title,
            creator_name,
            cover_url: details
                .get("thumbnail")
                .and_then(|t| t.get("thumbnails"))
                .and_then(|arr| arr.get(0))
                .and_then(|t| t.get("url"))
                .and_then(Value::as_str)
                .map(ToString::to_string),
            is_live,
            domain,
            aspect,
            language: details
                .get("language")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            content_rating: ContentRating::General,
            tags: if category.is_empty() {
                vec![]
            } else {
                vec![category.to_string()]
            },
            metadata: BTreeMap::new(),
        })
    }
}

impl LiveSite for YouTubeSite {
    fn platform_id(&self) -> &'static str {
        "youtube"
    }

    fn display_name(&self) -> &'static str {
        "YouTube"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();

        if host == "youtu.be" {
            let id = parsed.path_segments()?.find(|s| !s.is_empty())?;
            return Some(id.to_string());
        }

        if host != "youtube.com" && !host.ends_with(".youtube.com") {
            return None;
        }

        // `/watch?v=<video_id>`
        for (k, v) in parsed.query_pairs() {
            if k == "v" && !v.is_empty() {
                return Some(v.into_owned());
            }
        }

        let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["live", id, ..] | ["shorts", id, ..] => Some((*id).to_string()),
            [handle, ..] if handle.starts_with('@') => Some((*handle).to_string()),
            ["channel", id, ..] => Some((*id).to_string()),
            _ => None,
        }
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim();
        if !trimmed.is_empty()
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '_' | '-' | '.'))
        {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "youtube".to_string(),
            message: format!("invalid youtube video/handle id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core_types::ContentDomain;

    #[test]
    fn parses_youtube_slow_live_scenic_cam() {
        let fixture = r#"{
            "videoDetails": {
                "videoId": "jfKfPfyJRdk",
                "title": "Shibuya Crossing 24/7 Live Cam",
                "author": "TokyoLiveCam",
                "isLive": true,
                "category": "Travel & Events",
                "keywords": ["live cam", "24/7", "shibuya"]
            }
        }"#;
        let snap = YouTubeSite::parse_room_json(fixture).unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.room_id, "jfKfPfyJRdk");
        assert_eq!(snap.domain, ContentDomain::TravelOutdoor);
    }
}
