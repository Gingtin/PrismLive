//! One-way importer for legacy PureLive / PrismLive v5 follow JSON backups.

use std::collections::BTreeMap;

use prism_core::DomainClassifier;
use prism_core_types::{AspectProfile, ContentRating, PrismError, PrismResult, ProgressEvent};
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
    import_v5_follows_json_with_progress(store, json_str, "import_v5", |_| {})
}

/// Batched transactional v5 importer emitting [`ProgressEvent`] updates for >200ms UI progress streams.
pub fn import_v5_follows_json_with_progress<F>(
    store: &PrismStore,
    json_str: &str,
    task_id: &str,
    mut on_progress: F,
) -> PrismResult<ImportReport>
where
    F: FnMut(ProgressEvent),
{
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

    let total = items.len();
    let mut records = Vec::with_capacity(total);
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
        records.push(FollowRecord {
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
        });

        if (idx + 1).is_multiple_of(50) {
            on_progress(ProgressEvent {
                task_id: task_id.to_string(),
                stage: "parsing".to_string(),
                current: idx + 1,
                total,
                message: format!("已解析 {}/{}", idx + 1, total),
                done: false,
            });
        }
    }

    let imported = records.len();
    if !records.is_empty() {
        on_progress(ProgressEvent {
            task_id: task_id.to_string(),
            stage: "writing".to_string(),
            current: imported,
            total,
            message: format!("正在写入 {imported} 条关注记录"),
            done: false,
        });
        store.upsert_follows_batch(&records)?;
    }

    on_progress(ProgressEvent {
        task_id: task_id.to_string(),
        stage: "completed".to_string(),
        current: total,
        total,
        message: format!("导入完成：成功 {imported}，跳过 {skipped}"),
        done: true,
    });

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

        let mut events = Vec::new();
        let report2 =
            import_v5_follows_json_with_progress(&store, sample, "t1", |ev| events.push(ev))
                .unwrap();
        assert_eq!(report2.imported, 2);
        assert!(events.last().is_some_and(|e| e.done && e.current == 3));
    }
}
