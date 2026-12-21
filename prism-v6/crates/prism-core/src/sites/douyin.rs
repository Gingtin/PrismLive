use std::collections::BTreeMap;

use prism_core_types::{AspectProfile, ContentRating, PrismError, PrismResult, RoomSnapshot};
use serde_json::Value;

use crate::{DomainClassifier, LiveSite};

pub struct DouyinSite;

impl DouyinSite {
    /// Normalizes a Douyin web room JSON payload, auto-detecting vertical 9:16 portrait rooms
    /// (common for travel, outdoor, dance, and singing streams).
    pub fn parse_room_json(json_str: &str) -> PrismResult<RoomSnapshot> {
        let root: Value = serde_json::from_str(json_str).map_err(|e| PrismError::Parse {
            platform: "douyin".to_string(),
            message: format!("invalid json: {e}"),
        })?;

        let room = root
            .get("data")
            .and_then(|d| d.get("data"))
            .and_then(|arr| arr.get(0))
            .unwrap_or(&root);

        let room_id = room
            .get("id_str")
            .or_else(|| room.get("web_rid"))
            .and_then(Value::as_str)
            .ok_or_else(|| PrismError::Parse {
                platform: "douyin".to_string(),
                message: "missing `id_str`/`web_rid`".to_string(),
            })?
            .to_string();

        let title = room
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let creator_name = room
            .get("owner")
            .and_then(|o| o.get("nickname"))
            .and_then(Value::as_str)
            .unwrap_or(&room_id)
            .to_string();
        let is_live = room.get("status").and_then(Value::as_i64) == Some(2);

        let partition = room
            .get("partition_road_map")
            .and_then(|p| p.get("partition"))
            .and_then(|p| p.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let domain = DomainClassifier::classify(partition, std::slice::from_ref(&title));

        // Detect portrait vs landscape from stream resolution when available
        let width = room
            .get("stream_url")
            .and_then(|s| s.get("width"))
            .and_then(Value::as_u64);
        let height = room
            .get("stream_url")
            .and_then(|s| s.get("height"))
            .and_then(Value::as_u64);
        let aspect = match (width, height) {
            (Some(w), Some(h)) if h > w => AspectProfile::Portrait9x16,
            (Some(w), Some(h)) if w > h => AspectProfile::Landscape16x9,
            _ => AspectProfile::Auto,
        };

        Ok(RoomSnapshot {
            platform_id: "douyin".to_string(),
            room_id,
            title,
            creator_name,
            cover_url: None,
            is_live,
            domain,
            aspect,
            language: Some("zh".to_string()),
            content_rating: ContentRating::General,
            tags: if partition.is_empty() {
                vec![]
            } else {
                vec![partition.to_string()]
            },
            metadata: BTreeMap::new(),
        })
    }
}

impl LiveSite for DouyinSite {
    fn platform_id(&self) -> &'static str {
        "douyin"
    }

    fn display_name(&self) -> &'static str {
        "抖音"
    }

    fn try_parse_url(&self, input: &str) -> Option<String> {
        let parsed = crate::sites::extract_first_url(input)?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host != "live.douyin.com" && !host.ends_with(".live.douyin.com") {
            return None;
        }
        let seg = parsed.path_segments()?.find(|s| !s.is_empty())?;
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
            platform: "douyin".to_string(),
            message: format!("invalid douyin web_rid: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core_types::ContentDomain;

    #[test]
    fn detects_vertical_dance_stream_on_douyin() {
        let fixture = r#"{
            "data": {
                "data": [{
                    "id_str": "80017709309",
                    "title": "古典舞排练现场",
                    "status": 2,
                    "owner": { "nickname": "舞者清欢" },
                    "partition_road_map": { "partition": { "title": "舞蹈" } },
                    "stream_url": { "width": 720, "height": 1280 }
                }]
            }
        }"#;
        let snap = DouyinSite::parse_room_json(fixture).unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.domain, ContentDomain::DanceStage);
        assert_eq!(snap.aspect, AspectProfile::Portrait9x16);
    }
}
