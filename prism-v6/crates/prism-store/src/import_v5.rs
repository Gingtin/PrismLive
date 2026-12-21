//! One-way importer for legacy PureLive / PrismLive v5 follow JSON backups.

use std::collections::BTreeMap;

use prism_core::DomainClassifier;
use prism_core_types::{AspectProfile, ContentRating, PrismError, PrismResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::db::{FollowRecord, PrismStore};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub imported: usize,
    pub skipped: usize,
}

fn pick_str<'a>(obj: &'a serde_json::Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

/// Imports a v5 JSON backup (either a root array of room objects or `{ "follows": [...] }`).
pub fn import_v5_follows_json(store: &PrismStore, json_str: &str) -> PrismResult<ImportReport> {
    let root: Value = serde_json::from_str(json_str)
        .map_err(|e| PrismError::Storage(format!("invalid v5 backup JSON: {e}")))?;

    let items = if let Some(arr) = root.as_array() {
        arr
    } else if let Some(arr) = root
        .get("follows")
        .or_else(|| root.get("rooms"))
        .and_then(Value::as_array)
    {
        arr
    } else {
        return Err(PrismError::Storage(
            "expected JSON array or object containing `follows`/`rooms`".to_string(),
        ));
    };

    let mut imported = 0usize;
    let mut skipped = 0usize;

    for (idx, item) in items.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            skipped += 1;
            continue;
        };

        let Some(platform_id) = pick_str(obj, &["siteId", "platform", "platform_id"]) else {
            skipped += 1;
            continue;
        };
        let Some(room_id) = pick_str(obj, &["roomId", "room_id", "id"]) else {
            skipped += 1;
            continue;
        };

        let creator_name =
            pick_str(obj, &["userName", "nick", "creator_name", "name"]).unwrap_or(room_id);
        let title = pick_str(obj, &["title", "roomTitle"]).unwrap_or("");
        let category = pick_str(obj, &["category", "areaName", "area"]).unwrap_or("");

        let domain = DomainClassifier::classify(category, &[]);
        let record = FollowRecord {
            platform_id: platform_id.to_lowercase(),
            room_id: room_id.to_string(),
            creator_name: creator_name.to_string(),
            title: title.to_string(),
            domain,
            aspect: AspectProfile::Auto,
            language: None,
            content_rating: ContentRating::General,
            custom_space_id: None,
            metadata: BTreeMap::new(),
            followed_at_ms: idx as i64,
        };

        store.upsert_follow(&record)?;
        imported += 1;
    }

    Ok(ImportReport { imported, skipped })
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core_types::{ContentDomain, ContentFilterPolicy};

    #[test]
    fn imports_v5_backup_and_classifies_genres() {
        let store = PrismStore::open_in_memory().unwrap();
        let sample = r#"{
            "follows": [
                {"siteId": "Bilibili", "roomId": "101", "userName": "吉他手", "title": "民谣弹唱", "category": "唱见电台"},
                {"siteId": "douyin", "roomId": "202", "nick": "环游日记", "title": "西藏自驾", "areaName": "户外旅行"},
                {"bad": "entry"}
            ]
        }"#;

        let report = import_v5_follows_json(&store, sample).unwrap();
        assert_eq!(report.imported, 2);
        assert_eq!(report.skipped, 1);

        let follows = store
            .list_follows(&ContentFilterPolicy::default(), false)
            .unwrap();
        assert_eq!(follows.len(), 2);
        assert!(follows
            .iter()
            .any(|f| f.platform_id == "bilibili" && f.domain == ContentDomain::MusicPerformance));
        assert!(follows
            .iter()
            .any(|f| f.platform_id == "douyin" && f.domain == ContentDomain::TravelOutdoor));
    }
}
