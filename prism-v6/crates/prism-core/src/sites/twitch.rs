use std::collections::BTreeMap;

use prism_core_types::{AspectProfile, ContentRating, PrismError, PrismResult, RoomSnapshot};
use serde_json::Value;

use crate::{DomainClassifier, LiveSite};

pub struct TwitchSite;

impl TwitchSite {
    /// Normalizes a Twitch Helix/GQL stream JSON payload, mapping maturity/NSFW labels
    /// cleanly onto `ContentRating` so user opt-in and TV-safe lock policies apply uniformly.
    pub fn parse_room_json(json_str: &str) -> PrismResult<RoomSnapshot> {
        let root: Value = serde_json::from_str(json_str).map_err(|e| PrismError::Parse {
            platform: "twitch".to_string(),
            message: format!("invalid json: {e}"),
        })?;

        let stream = root
            .get("data")
            .and_then(|d| d.get(0))
            .or_else(|| root.get("stream"))
            .unwrap_or(&root);

        let room_id = stream
            .get("user_login")
            .or_else(|| stream.get("login"))
            .and_then(Value::as_str)
            .ok_or_else(|| PrismError::Parse {
                platform: "twitch".to_string(),
                message: "missing `user_login`/`login`".to_string(),
            })?
            .to_ascii_lowercase();

        let creator_name = stream
            .get("user_name")
            .or_else(|| stream.get("displayName"))
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();

        let title = stream
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let is_live = stream
            .get("type")
            .and_then(Value::as_str)
            .map(|t| t.eq_ignore_ascii_case("live"))
            .or_else(|| stream.get("isLive").and_then(Value::as_bool))
            .unwrap_or(false);

        let category = stream
            .get("game_name")
            .or_else(|| stream.get("game").and_then(|g| g.get("name")))
            .and_then(Value::as_str)
            .unwrap_or("");

        let mut tags: Vec<String> = stream
            .get("tags")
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

        // Map Twitch content classification labels & is_mature onto ContentRating
        let labels: Vec<String> = stream
            .get("content_classification_labels")
            .or_else(|| stream.get("contentClassificationLabels"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().or_else(|| v.get("id").and_then(Value::as_str)))
                    .map(|s| s.to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default();

        let is_mature = stream
            .get("is_mature")
            .or_else(|| stream.get("isMature"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let content_rating = if labels
            .iter()
            .any(|l| l.contains("sexual") || l.contains("explicit") || l.contains("nsfw"))
        {
            ContentRating::Nsfw
        } else if is_mature || !labels.is_empty() {
            ContentRating::Mature
        } else {
            ContentRating::General
        };

        let language = stream
            .get("language")
            .and_then(Value::as_str)
            .map(|s| s.to_ascii_lowercase());

        Ok(RoomSnapshot {
            platform_id: "twitch".to_string(),
            room_id,
            title,
            creator_name,
            cover_url: stream
                .get("thumbnail_url")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            is_live,
            domain,
            aspect: AspectProfile::Landscape16x9,
            language,
            content_rating,
            tags: if category.is_empty() {
                vec![]
            } else {
                vec![category.to_string()]
            },
            metadata: BTreeMap::new(),
        })
    }
}

impl LiveSite for TwitchSite {
    fn platform_id(&self) -> &'static str {
        "twitch"
    }

    fn display_name(&self) -> &'static str {
        "Twitch"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "twitch.tv" && !host.ends_with(".twitch.tv") {
            return None;
        }
        let seg = parsed.path_segments()?.find(|s| !s.is_empty())?;
        let lower = seg.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "directory" | "downloads" | "jobs" | "settings" | "videos" | "p" | "search"
        ) {
            return None;
        }
        if lower.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            Some(lower)
        } else {
            None
        }
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim().trim_start_matches('@').to_ascii_lowercase();
        if !trimmed.is_empty()
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Ok(trimmed);
        }
        Err(PrismError::Parse {
            platform: "twitch".to_string(),
            message: format!("invalid twitch channel login: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core_types::ContentDomain;

    #[test]
    fn parses_twitch_music_and_nsfw_classification() {
        let fixture = r#"{
            "data": [{
                "user_login": "tokyo_dj_live",
                "user_name": "TokyoDJ",
                "title": "Late Night Vinyl Set in Shibuya",
                "type": "live",
                "game_name": "Music",
                "language": "en",
                "is_mature": true,
                "content_classification_labels": ["SexualThemes"],
                "tags": ["Vinyl", "DJ"]
            }]
        }"#;
        let snap = TwitchSite::parse_room_json(fixture).unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.room_id, "tokyo_dj_live");
        assert_eq!(snap.domain, ContentDomain::MusicPerformance);
        assert_eq!(snap.content_rating, ContentRating::Nsfw);
    }
}
