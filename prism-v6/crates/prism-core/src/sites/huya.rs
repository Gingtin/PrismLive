use std::collections::BTreeMap;

use prism_core_types::{AspectProfile, ContentRating, PrismError, PrismResult, RoomSnapshot};
use serde_json::Value;

use crate::{DomainClassifier, LiveSite};

pub struct HuyaSite;

impl HuyaSite {
    /// Normalizes a Huya room payload (either `roomInfo.tLiveInfo` or flattened room JSON).
    pub fn parse_room_json(json_str: &str) -> PrismResult<RoomSnapshot> {
        let root: Value = serde_json::from_str(json_str).map_err(|e| PrismError::Parse {
            platform: "huya".to_string(),
            message: format!("invalid json: {e}"),
        })?;

        let live_info = root
            .get("roomInfo")
            .and_then(|r| r.get("tLiveInfo"))
            .unwrap_or(&root);

        let room_id = live_info
            .get("lProfileRoom")
            .or_else(|| live_info.get("profileRoom"))
            .or_else(|| live_info.get("room_id"))
            .and_then(|v| {
                v.as_str()
                    .map(ToString::to_string)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .ok_or_else(|| PrismError::Parse {
                platform: "huya".to_string(),
                message: "missing `lProfileRoom`/`room_id`".to_string(),
            })?;

        let title = live_info
            .get("sIntroduction")
            .or_else(|| live_info.get("sRoomName"))
            .or_else(|| live_info.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let creator_name = live_info
            .get("sNick")
            .or_else(|| live_info.get("nick"))
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();

        let is_live = root
            .get("roomInfo")
            .and_then(|r| r.get("eLiveStatus"))
            .or_else(|| live_info.get("eLiveStatus"))
            .or_else(|| live_info.get("isLive"))
            .map(|v| v.as_i64() == Some(2) || v.as_bool() == Some(true))
            .unwrap_or(false);

        let category = live_info
            .get("sGameFullName")
            .or_else(|| live_info.get("gameFullName"))
            .and_then(Value::as_str)
            .unwrap_or("");

        let domain = DomainClassifier::classify(category, std::slice::from_ref(&title));

        let screen_type = live_info.get("iScreenType").and_then(Value::as_i64);
        let aspect = match screen_type {
            Some(1) => AspectProfile::Portrait9x16,
            Some(0) => AspectProfile::Landscape16x9,
            _ => AspectProfile::Auto,
        };

        Ok(RoomSnapshot {
            platform_id: "huya".to_string(),
            room_id,
            title,
            creator_name,
            cover_url: live_info
                .get("sScreenshot")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            is_live,
            domain,
            aspect,
            language: Some("zh".to_string()),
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

impl LiveSite for HuyaSite {
    fn platform_id(&self) -> &'static str {
        "huya"
    }

    fn display_name(&self) -> &'static str {
        "虎牙"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "huya.com" && !host.ends_with(".huya.com") {
            return None;
        }
        let seg = parsed.path_segments()?.find(|s| !s.is_empty())?;
        if matches!(seg, "g" | "l" | "m" | "myfollow" | "download") {
            return None;
        }
        let rid: String = seg
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if rid.is_empty() {
            None
        } else {
            Some(rid)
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
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::Parse {
            platform: "huya".to_string(),
            message: format!("invalid huya room id: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core_types::ContentDomain;

    #[test]
    fn parses_huya_travel_and_portrait_room() {
        let fixture = r#"{
            "roomInfo": {
                "eLiveStatus": 2,
                "tLiveInfo": {
                    "lProfileRoom": 660000,
                    "sIntroduction": "川西高原自驾露营旅行",
                    "sNick": "阿远在路上",
                    "sGameFullName": "户外",
                    "iScreenType": 1
                }
            }
        }"#;
        let snap = HuyaSite::parse_room_json(fixture).unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.room_id, "660000");
        assert_eq!(snap.domain, ContentDomain::TravelOutdoor);
        assert_eq!(snap.aspect, AspectProfile::Portrait9x16);
    }
}
