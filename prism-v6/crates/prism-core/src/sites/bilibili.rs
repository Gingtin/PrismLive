use std::collections::BTreeMap;

use prism_core_types::{AspectProfile, ContentRating, PrismError, PrismResult, RoomSnapshot};
use serde_json::Value;

use crate::{DomainClassifier, LiveSite};

pub struct BilibiliSite;

impl BilibiliSite {
    /// Normalizes a Bilibili `get_info` JSON payload into a platform-agnostic `RoomSnapshot`.
    pub fn parse_room_info_json(json_str: &str) -> PrismResult<RoomSnapshot> {
        let root: Value = serde_json::from_str(json_str).map_err(|e| PrismError::Parse {
            platform: "bilibili".to_string(),
            message: format!("invalid json: {e}"),
        })?;

        let data = root.get("data").ok_or_else(|| PrismError::Parse {
            platform: "bilibili".to_string(),
            message: "missing `data` object".to_string(),
        })?;

        let room_id = data
            .get("room_id")
            .and_then(Value::as_i64)
            .map(|n| n.to_string())
            .ok_or_else(|| PrismError::Parse {
                platform: "bilibili".to_string(),
                message: "missing `room_id`".to_string(),
            })?;

        let title = data
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let creator_name = data
            .get("uname")
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();
        let cover_url = data
            .get("user_cover")
            .or_else(|| data.get("keyframe"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let is_live = data.get("live_status").and_then(Value::as_i64) == Some(1);

        let area = data.get("area_name").and_then(Value::as_str).unwrap_or("");
        let parent = data
            .get("parent_area_name")
            .and_then(Value::as_str)
            .unwrap_or("");
        let combined_cat = format!("{parent} {area}");
        let domain = DomainClassifier::classify(&combined_cat, &[]);

        let is_portrait = data.get("is_portrait").and_then(Value::as_bool) == Some(true);
        let aspect = if is_portrait {
            AspectProfile::Portrait9x16
        } else {
            AspectProfile::Auto
        };

        let mut metadata = BTreeMap::new();
        if !parent.is_empty() {
            metadata.insert("parent_area".to_string(), parent.to_string());
        }
        if !area.is_empty() {
            metadata.insert("area".to_string(), area.to_string());
        }

        Ok(RoomSnapshot {
            platform_id: "bilibili".to_string(),
            room_id,
            title,
            creator_name,
            cover_url,
            is_live,
            domain,
            aspect,
            language: Some("zh".to_string()),
            content_rating: ContentRating::General,
            tags: [parent, area]
                .into_iter()
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect(),
            metadata,
        })
    }
}

impl LiveSite for BilibiliSite {
    fn platform_id(&self) -> &'static str {
        "bilibili"
    }

    fn display_name(&self) -> &'static str {
        "哔哩哔哩"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "live.bilibili.com" && !host.ends_with(".live.bilibili.com") {
            return None;
        }
        let seg = parsed.path_segments()?.find(|s| !s.is_empty())?;
        let digits: String = seg.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            None
        } else {
            Some(digits)
        }
    }

    fn parse_room_id(&self, input: &str) -> PrismResult<String> {
        if let Some(id) = self.try_parse_url(input) {
            return Ok(id);
        }
        let trimmed = input.trim();
        if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "bilibili".to_string(),
            message: format!("invalid bilibili room id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core_types::ContentDomain;

    #[test]
    fn parses_bilibili_music_portrait_room_snapshot() {
        let fixture = r#"{
            "code": 0,
            "data": {
                "room_id": 21452505,
                "title": "深夜不插电吉他弹唱",
                "uname": "民谣小馆",
                "live_status": 1,
                "parent_area_name": "娱乐",
                "area_name": "唱见电台",
                "is_portrait": true,
                "user_cover": "https://i0.hdslb.com/cover.jpg"
            }
        }"#;

        let snap = BilibiliSite::parse_room_info_json(fixture).unwrap();
        assert_eq!(snap.room_id, "21452505");
        assert!(snap.is_live);
        assert_eq!(snap.domain, ContentDomain::MusicPerformance);
        assert_eq!(snap.aspect, AspectProfile::Portrait9x16);
    }
}
