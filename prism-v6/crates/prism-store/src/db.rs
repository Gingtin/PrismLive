use std::collections::BTreeMap;
use std::path::Path;

use parking_lot::Mutex;
use prism_core_types::{
    AspectProfile, ContentDomain, ContentFilterPolicy, ContentRating, PrismError, PrismResult,
    SpaceCollection,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::default_spaces;

const SCHEMA_VERSION: i64 = 1;
const KEY_CONTENT_FILTER_POLICY: &str = "content_filter_policy";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowRecord {
    pub platform_id: String,
    pub room_id: String,
    pub creator_name: String,
    pub title: String,
    pub domain: ContentDomain,
    pub aspect: AspectProfile,
    pub language: Option<String>,
    pub content_rating: ContentRating,
    pub custom_space_id: Option<String>,
    pub metadata: BTreeMap<String, String>,
    pub followed_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchHistoryEntry {
    pub platform_id: String,
    pub room_id: String,
    pub title: String,
    pub creator_name: String,
    pub watched_at_ms: i64,
    pub duration_secs: i64,
}

pub struct PrismStore {
    conn: Mutex<Connection>,
}

fn db_err(err: rusqlite::Error) -> PrismError {
    PrismError::Storage(err.to_string())
}

fn json_err(err: serde_json::Error) -> PrismError {
    PrismError::Storage(format!("json serialization error: {err}"))
}

impl PrismStore {
    pub fn open<P: AsRef<Path>>(path: P) -> PrismResult<Self> {
        let conn = Connection::open(path).map_err(db_err)?;
        Self::init_connection(conn)
    }

    pub fn open_in_memory() -> PrismResult<Self> {
        let conn = Connection::open_in_memory().map_err(db_err)?;
        Self::init_connection(conn)
    }

    fn init_connection(conn: Connection) -> PrismResult<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(db_err)?;

        let store = Self {
            conn: Mutex::new(conn),
        };
        store.migrate()?;
        store.seed_defaults_if_empty()?;
        Ok(store)
    }

    fn migrate(&self) -> PrismResult<()> {
        let conn = self.conn.lock();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_meta (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                version INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS spaces (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                icon TEXT NOT NULL,
                domains_json TEXT NOT NULL,
                pinned_room_keys_json TEXT NOT NULL,
                requires_nsfw_opt_in INTEGER NOT NULL DEFAULT 0,
                sort_order INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS follows (
                platform_id TEXT NOT NULL,
                room_id TEXT NOT NULL,
                creator_name TEXT NOT NULL,
                title TEXT NOT NULL,
                domain_json TEXT NOT NULL,
                aspect_json TEXT NOT NULL,
                language TEXT,
                content_rating_json TEXT NOT NULL,
                custom_space_id TEXT,
                metadata_json TEXT NOT NULL,
                followed_at_ms INTEGER NOT NULL,
                PRIMARY KEY (platform_id, room_id)
             );
             CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value_json TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS watch_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                platform_id TEXT NOT NULL,
                room_id TEXT NOT NULL,
                title TEXT NOT NULL,
                creator_name TEXT NOT NULL,
                watched_at_ms INTEGER NOT NULL,
                duration_secs INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_watch_history_time
                ON watch_history (watched_at_ms DESC);",
        )
        .map_err(db_err)?;

        conn.execute(
            "INSERT INTO schema_meta (id, version) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET version = excluded.version",
            params![SCHEMA_VERSION],
        )
        .map_err(db_err)?;
        Ok(())
    }

    fn seed_defaults_if_empty(&self) -> PrismResult<()> {
        let count: i64 = {
            let conn = self.conn.lock();
            conn.query_row("SELECT COUNT(*) FROM spaces", [], |row| row.get(0))
                .map_err(db_err)?
        };
        if count == 0 {
            for (idx, space) in default_spaces().iter().enumerate() {
                self.upsert_space(space, idx as i64)?;
            }
        }
        Ok(())
    }

    pub fn upsert_space(&self, space: &SpaceCollection, sort_order: i64) -> PrismResult<()> {
        let domains_json = serde_json::to_string(&space.domains).map_err(json_err)?;
        let pinned_json = serde_json::to_string(&space.pinned_room_keys).map_err(json_err)?;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO spaces (
                id, name, icon, domains_json, pinned_room_keys_json, requires_nsfw_opt_in, sort_order
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                icon = excluded.icon,
                domains_json = excluded.domains_json,
                pinned_room_keys_json = excluded.pinned_room_keys_json,
                requires_nsfw_opt_in = excluded.requires_nsfw_opt_in,
                sort_order = excluded.sort_order",
            params![
                space.id,
                space.name,
                space.icon,
                domains_json,
                pinned_json,
                i64::from(space.requires_nsfw_opt_in),
                sort_order
            ],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn delete_space(&self, id: &str) -> PrismResult<bool> {
        let conn = self.conn.lock();
        let affected = conn
            .execute("DELETE FROM spaces WHERE id = ?1", params![id])
            .map_err(db_err)?;
        Ok(affected > 0)
    }

    /// Lists Spaces respecting the active `ContentFilterPolicy` and TV-mode safe lock.
    pub fn list_spaces(
        &self,
        policy: &ContentFilterPolicy,
        is_tv_mode: bool,
    ) -> PrismResult<Vec<SpaceCollection>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT id, name, icon, domains_json, pinned_room_keys_json, requires_nsfw_opt_in
                 FROM spaces ORDER BY sort_order ASC, id ASC",
            )
            .map_err(db_err)?;

        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })
            .map_err(db_err)?;

        let mut spaces = Vec::new();
        for row in rows {
            let (id, name, icon, domains_json, pinned_json, nsfw_flag) = row.map_err(db_err)?;
            let requires_nsfw_opt_in = nsfw_flag != 0;
            if requires_nsfw_opt_in && !policy.allows(ContentRating::Nsfw, is_tv_mode) {
                continue;
            }
            let domains: Vec<ContentDomain> =
                serde_json::from_str(&domains_json).map_err(json_err)?;
            let pinned_room_keys: Vec<String> =
                serde_json::from_str(&pinned_json).map_err(json_err)?;
            spaces.push(SpaceCollection {
                id,
                name,
                icon,
                domains,
                pinned_room_keys,
                requires_nsfw_opt_in,
            });
        }
        Ok(spaces)
    }

    pub fn upsert_follow(&self, record: &FollowRecord) -> PrismResult<()> {
        let domain_json = serde_json::to_string(&record.domain).map_err(json_err)?;
        let aspect_json = serde_json::to_string(&record.aspect).map_err(json_err)?;
        let rating_json = serde_json::to_string(&record.content_rating).map_err(json_err)?;
        let metadata_json = serde_json::to_string(&record.metadata).map_err(json_err)?;

        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO follows (
                platform_id, room_id, creator_name, title, domain_json, aspect_json,
                language, content_rating_json, custom_space_id, metadata_json, followed_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(platform_id, room_id) DO UPDATE SET
                creator_name = excluded.creator_name,
                title = excluded.title,
                domain_json = excluded.domain_json,
                aspect_json = excluded.aspect_json,
                language = excluded.language,
                content_rating_json = excluded.content_rating_json,
                custom_space_id = excluded.custom_space_id,
                metadata_json = excluded.metadata_json,
                followed_at_ms = excluded.followed_at_ms",
            params![
                record.platform_id,
                record.room_id,
                record.creator_name,
                record.title,
                domain_json,
                aspect_json,
                record.language,
                rating_json,
                record.custom_space_id,
                metadata_json,
                record.followed_at_ms
            ],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn remove_follow(&self, platform_id: &str, room_id: &str) -> PrismResult<bool> {
        let conn = self.conn.lock();
        let affected = conn
            .execute(
                "DELETE FROM follows WHERE platform_id = ?1 AND room_id = ?2",
                params![platform_id, room_id],
            )
            .map_err(db_err)?;
        Ok(affected > 0)
    }

    pub fn list_follows(
        &self,
        policy: &ContentFilterPolicy,
        is_tv_mode: bool,
    ) -> PrismResult<Vec<FollowRecord>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT platform_id, room_id, creator_name, title, domain_json, aspect_json,
                        language, content_rating_json, custom_space_id, metadata_json, followed_at_ms
                 FROM follows ORDER BY followed_at_ms DESC",
            )
            .map_err(db_err)?;

        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, String>(9)?,
                    row.get::<_, i64>(10)?,
                ))
            })
            .map_err(db_err)?;

        let mut out = Vec::new();
        for row in rows {
            let (
                platform_id,
                room_id,
                creator_name,
                title,
                domain_json,
                aspect_json,
                language,
                rating_json,
                custom_space_id,
                metadata_json,
                followed_at_ms,
            ) = row.map_err(db_err)?;

            let content_rating: ContentRating =
                serde_json::from_str(&rating_json).map_err(json_err)?;
            if !policy.allows(content_rating, is_tv_mode) {
                continue;
            }
            let domain: ContentDomain = serde_json::from_str(&domain_json).map_err(json_err)?;
            let aspect: AspectProfile = serde_json::from_str(&aspect_json).map_err(json_err)?;
            let metadata: BTreeMap<String, String> =
                serde_json::from_str(&metadata_json).map_err(json_err)?;

            out.push(FollowRecord {
                platform_id,
                room_id,
                creator_name,
                title,
                domain,
                aspect,
                language,
                content_rating,
                custom_space_id,
                metadata,
                followed_at_ms,
            });
        }
        Ok(out)
    }

    pub fn get_content_filter_policy(&self) -> PrismResult<ContentFilterPolicy> {
        let conn = self.conn.lock();
        let raw: Option<String> = conn
            .query_row(
                "SELECT value_json FROM settings WHERE key = ?1",
                params![KEY_CONTENT_FILTER_POLICY],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?;

        match raw {
            Some(json) => serde_json::from_str(&json).map_err(json_err),
            None => Ok(ContentFilterPolicy::default()),
        }
    }

    pub fn set_content_filter_policy(&self, policy: &ContentFilterPolicy) -> PrismResult<()> {
        let json = serde_json::to_string(policy).map_err(json_err)?;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO settings (key, value_json) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
            params![KEY_CONTENT_FILTER_POLICY, json],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn record_watch_history(&self, entry: &WatchHistoryEntry) -> PrismResult<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO watch_history (
                platform_id, room_id, title, creator_name, watched_at_ms, duration_secs
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                entry.platform_id,
                entry.room_id,
                entry.title,
                entry.creator_name,
                entry.watched_at_ms,
                entry.duration_secs
            ],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn recent_history(&self, limit: usize) -> PrismResult<Vec<WatchHistoryEntry>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT platform_id, room_id, title, creator_name, watched_at_ms, duration_secs
                 FROM watch_history ORDER BY watched_at_ms DESC LIMIT ?1",
            )
            .map_err(db_err)?;

        let rows = stmt
            .query_map(params![limit as i64], |row| {
                Ok(WatchHistoryEntry {
                    platform_id: row.get(0)?,
                    room_id: row.get(1)?,
                    title: row.get(2)?,
                    creator_name: row.get(3)?,
                    watched_at_ms: row.get(4)?,
                    duration_secs: row.get(5)?,
                })
            })
            .map_err(db_err)?;

        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(db_err)?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeds_default_spaces_and_respects_nsfw_policy() {
        let store = PrismStore::open_in_memory().unwrap();
        let default_policy = store.get_content_filter_policy().unwrap();
        assert!(!default_policy.allow_nsfw);
        assert!(default_policy.tv_safe_lock);

        let spaces = store.list_spaces(&default_policy, false).unwrap();
        assert_eq!(spaces.len(), 5);

        let private_space = SpaceCollection {
            id: "private_test".to_string(),
            name: "自测空间".to_string(),
            icon: "lock".to_string(),
            domains: vec![ContentDomain::Custom("private".to_string())],
            pinned_room_keys: vec![],
            requires_nsfw_opt_in: true,
        };
        store.upsert_space(&private_space, 99).unwrap();

        // Hidden by default
        assert_eq!(store.list_spaces(&default_policy, false).unwrap().len(), 5);

        // Persisted opt-in enables it on personal device, still locked on TV
        let opted_in = ContentFilterPolicy {
            allow_nsfw: true,
            ..default_policy
        };
        store.set_content_filter_policy(&opted_in).unwrap();
        let loaded = store.get_content_filter_policy().unwrap();
        assert!(loaded.allow_nsfw);
        assert_eq!(store.list_spaces(&loaded, false).unwrap().len(), 6);
        assert_eq!(store.list_spaces(&loaded, true).unwrap().len(), 5);
    }

    #[test]
    fn follows_and_history_roundtrip() {
        let store = PrismStore::open_in_memory().unwrap();
        let rec = FollowRecord {
            platform_id: "bilibili".to_string(),
            room_id: "12345".to_string(),
            creator_name: "旅行者".to_string(),
            title: "川西自驾慢直播".to_string(),
            domain: ContentDomain::TravelOutdoor,
            aspect: AspectProfile::Auto,
            language: Some("zh".to_string()),
            content_rating: ContentRating::General,
            custom_space_id: Some("travel".to_string()),
            metadata: BTreeMap::new(),
            followed_at_ms: 1_700_000_000_000,
        };
        store.upsert_follow(&rec).unwrap();
        let policy = ContentFilterPolicy::default();
        let list = store.list_follows(&policy, false).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].domain, ContentDomain::TravelOutdoor);

        store
            .record_watch_history(&WatchHistoryEntry {
                platform_id: "bilibili".to_string(),
                room_id: "12345".to_string(),
                title: "川西自驾慢直播".to_string(),
                creator_name: "旅行者".to_string(),
                watched_at_ms: 1_700_000_005_000,
                duration_secs: 420,
            })
            .unwrap();
        let hist = store.recent_history(10).unwrap();
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].duration_secs, 420);
    }

    #[test]
    fn concurrent_wal_stress_across_four_connections_without_busy_errors() {
        let db_path = std::env::temp_dir().join(format!(
            "prism_wal_stress_{}_{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_file(&db_path);
        // Initialize schema & WAL mode once before spawning concurrent connections.
        let init_store = PrismStore::open(&db_path).unwrap();
        drop(init_store);

        let mut threads = Vec::new();
        for tid in 0..4usize {
            let p = db_path.clone();
            threads.push(std::thread::spawn(move || {
                let store = PrismStore::open(&p).unwrap();
                let policy = ContentFilterPolicy::default();
                for i in 0..40usize {
                    let room_id = format!("t{tid}_r{i}");
                    store
                        .upsert_follow(&FollowRecord {
                            platform_id: "bilibili".to_string(),
                            room_id: room_id.clone(),
                            creator_name: format!("Creator {tid}"),
                            title: format!("Stream {i}"),
                            domain: ContentDomain::MusicPerformance,
                            aspect: AspectProfile::Auto,
                            language: Some("zh".to_string()),
                            content_rating: ContentRating::General,
                            custom_space_id: None,
                            metadata: BTreeMap::new(),
                            followed_at_ms: (tid * 1000 + i) as i64,
                        })
                        .unwrap();
                    store
                        .record_watch_history(&WatchHistoryEntry {
                            platform_id: "bilibili".to_string(),
                            room_id,
                            title: format!("Stream {i}"),
                            creator_name: format!("Creator {tid}"),
                            watched_at_ms: (tid * 1000 + i) as i64,
                            duration_secs: 60,
                        })
                        .unwrap();
                    let _ = store.list_spaces(&policy, false).unwrap();
                }
            }));
        }

        for t in threads {
            t.join().unwrap();
        }

        let verify = PrismStore::open(&db_path).unwrap();
        let follows = verify
            .list_follows(&ContentFilterPolicy::default(), false)
            .unwrap();
        assert_eq!(follows.len(), 160);
        let history = verify.recent_history(200).unwrap();
        assert_eq!(history.len(), 160);

        let _ = std::fs::remove_file(&db_path);
        let _ = std::fs::remove_file(db_path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(db_path.with_extension("sqlite-shm"));
    }
}
