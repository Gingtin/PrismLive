use std::collections::BTreeMap;

use prism_core_types::{AspectProfile, ContentRating, PrismError, PrismResult, RoomSnapshot};
use serde_json::Value;

use crate::{DomainClassifier, LiveSite};

pub struct DouyuSite;

impl DouyuSite {
    /// Normalizes a Douyu betard room JSON payload into a `RoomSnapshot`.
    pub fn parse_betard_json(json_str: &str) -> PrismResult<RoomSnapshot> {
        let root: Value = serde_json::from_str(json_str).map_err(|e| PrismError::Parse {
            platform: "douyu".to_string(),
            message: format!("invalid json: {e}"),
        })?;
        let room = root.get("room").unwrap_or(&root);

        let room_id = room
            .get("room_id")
            .and_then(|v| {
                v.as_i64()
                    .map(|n| n.to_string())
                    .or_else(|| v.as_str().map(ToString::to_string))
            })
            .ok_or_else(|| PrismError::Parse {
                platform: "douyu".to_string(),
                message: "missing `room_id`".to_string(),
            })?;

        let title = room
            .get("room_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let creator_name = room
            .get("nickname")
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();
        let cover_url = room
            .get("room_pic")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let is_live = room.get("show_status").and_then(Value::as_i64) == Some(1)
            && room.get("videoLoop").and_then(Value::as_i64).unwrap_or(0) == 0;
        let cate = room.get("cate_name").and_then(Value::as_str).unwrap_or("");
        let domain = DomainClassifier::classify(cate, &[]);

        Ok(RoomSnapshot {
            platform_id: "douyu".to_string(),
            room_id,
            title,
            creator_name,
            cover_url,
            is_live,
            domain,
            aspect: AspectProfile::Auto,
            language: Some("zh".to_string()),
            content_rating: ContentRating::General,
            tags: if cate.is_empty() {
                vec![]
            } else {
                vec![cate.to_string()]
            },
            metadata: BTreeMap::new(),
        })
    }
}

impl LiveSite for DouyuSite {
    fn platform_id(&self) -> &'static str {
        "douyu"
    }

    fn display_name(&self) -> &'static str {
        "斗鱼"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "douyu.com" && !host.ends_with(".douyu.com") {
            return None;
        }
        // Check `?rid=<id>` (topic rooms) first
        if let Some((_, val)) = parsed.query_pairs().find(|(k, _)| k == "rid") {
            let digits: String = val.chars().take_while(char::is_ascii_digit).collect();
            if !digits.is_empty() {
                return Some(digits);
            }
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
            platform: "douyu".to_string(),
            message: format!("invalid douyu room id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core_types::ContentDomain;

    #[test]
    fn parses_douyu_outdoor_room_and_excludes_loop_replays() {
        let fixture = r#"{
            "room": {
                "room_id": 9999,
                "room_name": "新疆独库公路自驾",
                "nickname": "阿远在路上",
                "show_status": 1,
                "videoLoop": 0,
                "cate_name": "户外",
                "room_pic": "https://rpic.douyucdn.cn/cover.jpg"
            }
        }"#;
        let snap = DouyuSite::parse_betard_json(fixture).unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.domain, ContentDomain::TravelOutdoor);
    }
}
