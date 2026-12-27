use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use prism_core_types::{
    AspectProfile, ContentDomain, ContentFilterPolicy, ContentRating, CursorPage, MutationAck,
    PageCursor, PrismError, PrismResult, SpaceCollection,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::default_spaces;

const SCHEMA_VERSION: i64 = 4;
const KEY_CONTENT_FILTER_POLICY: &str = "content_filter_policy";
static FALLBACK_ID_SEQ: AtomicU64 = AtomicU64::new(1);

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn generate_fallback_id(prefix: &str) -> String {
    let seq = FALLBACK_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}_{}_{seq}", now_epoch_ms())
}

/// Lightweight list DTO for follow cards (strictly excludes `metadata` blobs/large fields).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowSummary {
    pub platform_id: String,
    pub room_id: String,
    pub creator_name: String,
    pub title: String,
    #[serde(default)]
    pub cover_url: Option<String>,
    pub domain: ContentDomain,
    pub aspect: AspectProfile,
    pub content_rating: ContentRating,
    pub custom_space_id: Option<String>,
    pub followed_at_ms: i64,
}

/// Optional in-memory cache extension point for hot follow summary pages.
pub trait FollowSummaryCache: Send + Sync {
    fn get_page(&self, cache_key: &str) -> Option<CursorPage<FollowSummary>>;
    fn put_page(&self, cache_key: String, page: CursorPage<FollowSummary>);
    fn invalidate_all(&self);
}

/// Default zero-overhead no-op cache implementation.
#[derive(Debug, Default)]
pub struct NoopFollowSummaryCache;

impl FollowSummaryCache for NoopFollowSummaryCache {
    fn get_page(&self, _cache_key: &str) -> Option<CursorPage<FollowSummary>> {
        None
    }

    fn put_page(&self, _cache_key: String, _page: CursorPage<FollowSummary>) {}

    fn invalidate_all(&self) {}
}

struct CachedSummaryPage {
    page: CursorPage<FollowSummary>,
    inserted_at: Instant,
    last_access_tick: u64,
}

struct LruCacheState {
    entries: HashMap<String, CachedSummaryPage>,
    tick: u64,
}

/// Bounded in-memory LRU + TTL cache for hot [`FollowSummary`] cursor pages.
pub struct LruFollowSummaryCache {
    max_entries: usize,
    ttl: Duration,
    state: Mutex<LruCacheState>,
}

impl LruFollowSummaryCache {
    pub fn new(max_entries: usize, ttl: Duration) -> Self {
        Self {
            max_entries: max_entries.max(1),
            ttl,
            state: Mutex::new(LruCacheState {
                entries: HashMap::new(),
                tick: 0,
            }),
        }
    }

    pub fn len(&self) -> usize {
        self.state.lock().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.state.lock().entries.is_empty()
    }
}

impl FollowSummaryCache for LruFollowSummaryCache {
    fn get_page(&self, cache_key: &str) -> Option<CursorPage<FollowSummary>> {
        let mut st = self.state.lock();
        let expired = st
            .entries
            .get(cache_key)
            .is_some_and(|e| e.inserted_at.elapsed() >= self.ttl);
        if expired {
            st.entries.remove(cache_key);
            return None;
        }
        let next_tick = st.tick.wrapping_add(1);
        st.tick = next_tick;
        let entry = st.entries.get_mut(cache_key)?;
        entry.last_access_tick = next_tick;
        Some(entry.page.clone())
    }

    fn put_page(&self, cache_key: String, page: CursorPage<FollowSummary>) {
        let mut st = self.state.lock();
        if !st.entries.contains_key(&cache_key) && st.entries.len() >= self.max_entries {
            if let Some(evict_key) = st
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_access_tick)
                .map(|(k, _)| k.clone())
            {
                st.entries.remove(&evict_key);
            }
        }
        let next_tick = st.tick.wrapping_add(1);
        st.tick = next_tick;
        st.entries.insert(
            cache_key,
            CachedSummaryPage {
                page,
                inserted_at: Instant::now(),
                last_access_tick: next_tick,
            },
        );
    }

    fn invalidate_all(&self) {
        self.state.lock().entries.clear();
    }
}

/// Persisted metadata for an installed community plugin bundle (no script secret/key material).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRecord {
    pub id: String,
    pub name: String,
    pub version: String,
    pub sha256_hex: String,
    pub enabled: bool,
    pub source_url: Option<String>,
    pub content_rating: ContentRating,
    #[serde(default)]
    pub manifest_json: String,
    #[serde(default)]
    pub script_source: String,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreBackupBundle {
    #[serde(default = "default_bundle_version")]
    pub bundle_version: u32,
    #[serde(default)]
    pub schema_version: i64,
    #[serde(default)]
    pub exported_at_ms: i64,
    #[serde(default)]
    pub spaces: Vec<SpaceCollection>,
    #[serde(default)]
    pub follows: Vec<FollowRecord>,
    #[serde(default)]
    pub iptv_subscriptions: Vec<IptvSubscriptionRecord>,
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
    #[serde(default)]
    pub client_preferences: Option<serde_json::Value>,
}

fn default_bundle_version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupImportSummary {
    pub spaces_imported: usize,
    pub follows_imported: usize,
    pub iptv_imported: usize,
    pub settings_imported: usize,
    #[serde(default)]
    pub client_preferences: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IptvSubscriptionRecord {
    pub id: String,
    pub name: String,
    pub m3u_url: String,
    pub epg_url: String,
    pub content_rating: ContentRating,
    pub updated_at_ms: i64,
}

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
    /// Client-generated UUID/ULID primary key supporting optimistic UI & idempotent retries.
    #[serde(default)]
    pub id: String,
    pub platform_id: String,
    pub room_id: String,
    pub title: String,
    pub creator_name: String,
    pub watched_at_ms: i64,
    pub duration_secs: i64,
}

pub struct PrismStore {
    conn: Mutex<Connection>,
    summary_cache: Arc<dyn FollowSummaryCache>,
}

fn db_err(err: rusqlite::Error) -> PrismError {
    PrismError::Storage(err.to_string())
}

fn json_err(err: serde_json::Error) -> PrismError {
    PrismError::Storage(format!("json serialization error: {err}"))
}

fn follow_cache_key(
    policy: &ContentFilterPolicy,
    is_tv_mode: bool,
    custom_space_id: Option<&str>,
    cursor: Option<&PageCursor>,
    limit: usize,
) -> String {
    let space = custom_space_id.unwrap_or("\u{0}ALL");
    let cur = cursor
        .map(|c| format!("{}\u{1f}{}", c.sort_ts_ms, c.tie_id))
        .unwrap_or_default();
    format!(
        "{}\u{1f}{}\u{1f}{}\u{1f}{space}\u{1f}{limit}\u{1f}{cur}",
        u8::from(policy.allow_nsfw),
        u8::from(policy.tv_safe_lock),
        u8::from(is_tv_mode)
    )
}

impl PrismStore {
    pub fn open<P: AsRef<Path>>(path: P) -> PrismResult<Self> {
        Self::open_with_cache(path, Arc::new(NoopFollowSummaryCache))
    }

    pub fn open_with_cache<P: AsRef<Path>>(
        path: P,
        summary_cache: Arc<dyn FollowSummaryCache>,
    ) -> PrismResult<Self> {
        let conn = Connection::open(path).map_err(db_err)?;
        Self::init_connection(conn, summary_cache)
    }

    pub fn open_in_memory() -> PrismResult<Self> {
        Self::open_in_memory_with_cache(Arc::new(NoopFollowSummaryCache))
    }

    pub fn open_in_memory_with_cache(
        summary_cache: Arc<dyn FollowSummaryCache>,
    ) -> PrismResult<Self> {
        let conn = Connection::open_in_memory().map_err(db_err)?;
        Self::init_connection(conn, summary_cache)
    }

    fn init_connection(
        conn: Connection,
        summary_cache: Arc<dyn FollowSummaryCache>,
    ) -> PrismResult<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(db_err)?;

        let store = Self {
            conn: Mutex::new(conn),
            summary_cache,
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
                id TEXT PRIMARY KEY,
                platform_id TEXT NOT NULL,
                room_id TEXT NOT NULL,
                title TEXT NOT NULL,
                creator_name TEXT NOT NULL,
                watched_at_ms INTEGER NOT NULL,
                duration_secs INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_watch_history_time_id
                ON watch_history (watched_at_ms DESC, id DESC);
             CREATE INDEX IF NOT EXISTS idx_follows_time
                ON follows (followed_at_ms DESC, platform_id ASC, room_id ASC);
             CREATE INDEX IF NOT EXISTS idx_follows_space
                ON follows (custom_space_id, followed_at_ms DESC);
             CREATE TABLE IF NOT EXISTS iptv_subscriptions (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                m3u_url TEXT NOT NULL,
                epg_url TEXT NOT NULL,
                content_rating_json TEXT NOT NULL,
                updated_at_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_iptv_updated
                ON iptv_subscriptions (updated_at_ms DESC, id ASC);
             CREATE TABLE IF NOT EXISTS credentials (
                account_key TEXT PRIMARY KEY,
                nonce_hex TEXT NOT NULL,
                ciphertext_hex TEXT NOT NULL,
                status TEXT NOT NULL,
                updated_at_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS plugins (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                version TEXT NOT NULL,
                sha256_hex TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                source_url TEXT,
                content_rating_json TEXT NOT NULL,
                manifest_json TEXT NOT NULL DEFAULT '',
                script_source TEXT NOT NULL DEFAULT '',
                updated_at_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_plugins_updated
                ON plugins (updated_at_ms DESC, id ASC);",
        )
        .map_err(db_err)?;

        // Lossless migration: add manifest_json / script_source columns on older plugins tables.
        for col in ["manifest_json", "script_source"] {
            let exists: Option<String> = conn
                .query_row(
                    "SELECT name FROM pragma_table_info('plugins') WHERE name = ?1",
                    params![col],
                    |row| row.get(0),
                )
                .optional()
                .map_err(db_err)?;
            if exists.is_none() {
                conn.execute(
                    &format!("ALTER TABLE plugins ADD COLUMN {col} TEXT NOT NULL DEFAULT ''"),
                    [],
                )
                .map_err(db_err)?;
            }
        }

        // Lossless v2 -> v3 migration: convert legacy INTEGER watch_history.id to TEXT UUID/ULID key.
        let id_col_type: Option<String> = conn
            .query_row(
                "SELECT type FROM pragma_table_info('watch_history') WHERE name = 'id'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?;
        if id_col_type.is_some_and(|t| t.eq_ignore_ascii_case("INTEGER")) {
            conn.execute_batch(
                "BEGIN IMMEDIATE;
                 CREATE TABLE watch_history_v3 (
                    id TEXT PRIMARY KEY,
                    platform_id TEXT NOT NULL,
                    room_id TEXT NOT NULL,
                    title TEXT NOT NULL,
                    creator_name TEXT NOT NULL,
                    watched_at_ms INTEGER NOT NULL,
                    duration_secs INTEGER NOT NULL DEFAULT 0
                 );
                 INSERT OR IGNORE INTO watch_history_v3 (
                    id, platform_id, room_id, title, creator_name, watched_at_ms, duration_secs
                 ) SELECT CAST(id AS TEXT), platform_id, room_id, title, creator_name, watched_at_ms, duration_secs
                   FROM watch_history;
                 DROP TABLE watch_history;
                 ALTER TABLE watch_history_v3 RENAME TO watch_history;
                 CREATE INDEX IF NOT EXISTS idx_watch_history_time_id
                    ON watch_history (watched_at_ms DESC, id DESC);
                 COMMIT;",
            )
            .map_err(db_err)?;
        }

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
        let _ = self.upsert_space_ack(space, sort_order)?;
        Ok(())
    }

    pub fn upsert_space_ack(
        &self,
        space: &SpaceCollection,
        sort_order: i64,
    ) -> PrismResult<MutationAck> {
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
        Ok(MutationAck {
            id: space.id.clone(),
            ok: true,
            updated_at_ms: now_epoch_ms(),
        })
    }

    pub fn delete_space(&self, id: &str) -> PrismResult<bool> {
        Ok(self.delete_space_ack(id)?.ok)
    }

    pub fn delete_space_ack(&self, id: &str) -> PrismResult<MutationAck> {
        let conn = self.conn.lock();
        conn.execute_batch("SAVEPOINT sp_delete_space")
            .map_err(db_err)?;
        let res = (|| -> PrismResult<usize> {
            conn.execute(
                "UPDATE follows SET custom_space_id = NULL WHERE custom_space_id = ?1",
                params![id],
            )
            .map_err(db_err)?;
            conn.execute("DELETE FROM spaces WHERE id = ?1", params![id])
                .map_err(db_err)
        })();
        let affected = match res {
            Ok(n) => {
                conn.execute_batch("RELEASE SAVEPOINT sp_delete_space")
                    .map_err(db_err)?;
                n
            }
            Err(e) => {
                let _ = conn.execute_batch(
                    "ROLLBACK TO SAVEPOINT sp_delete_space; RELEASE SAVEPOINT sp_delete_space;",
                );
                return Err(e);
            }
        };
        self.summary_cache.invalidate_all();
        Ok(MutationAck {
            id: id.to_string(),
            ok: affected > 0,
            updated_at_ms: now_epoch_ms(),
        })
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
        let _ = self.upsert_follow_ack(record)?;
        Ok(())
    }

    /// Idempotent upsert returning a lightweight [`MutationAck`] for optimistic UIs.
    pub fn upsert_follow_ack(&self, record: &FollowRecord) -> PrismResult<MutationAck> {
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
        self.summary_cache.invalidate_all();
        Ok(MutationAck {
            id: format!("{}:{}", record.platform_id, record.room_id),
            ok: true,
            updated_at_ms: record.followed_at_ms,
        })
    }

    pub fn remove_follow(&self, platform_id: &str, room_id: &str) -> PrismResult<bool> {
        let ack = self.remove_follow_ack(platform_id, room_id)?;
        Ok(ack.ok)
    }

    /// Idempotent delete returning a lightweight [`MutationAck`].
    pub fn remove_follow_ack(&self, platform_id: &str, room_id: &str) -> PrismResult<MutationAck> {
        let conn = self.conn.lock();
        let affected = conn
            .execute(
                "DELETE FROM follows WHERE platform_id = ?1 AND room_id = ?2",
                params![platform_id, room_id],
            )
            .map_err(db_err)?;
        self.summary_cache.invalidate_all();
        Ok(MutationAck {
            id: format!("{platform_id}:{room_id}"),
            ok: affected > 0,
            updated_at_ms: now_epoch_ms(),
        })
    }

    /// Moves a batch of follows into a Space (`None` clears assignment) inside one transaction.
    pub fn move_follows_to_space_ack(
        &self,
        keys: &[(String, String)],
        custom_space_id: Option<&str>,
    ) -> PrismResult<MutationAck> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(db_err)?;
        let mut updated = 0usize;
        {
            let mut stmt = tx
                .prepare_cached(
                    "UPDATE follows SET custom_space_id = ?1 WHERE platform_id = ?2 AND room_id = ?3",
                )
                .map_err(db_err)?;
            for (platform_id, room_id) in keys {
                updated += stmt
                    .execute(params![custom_space_id, platform_id, room_id])
                    .map_err(db_err)?;
            }
        }
        tx.commit().map_err(db_err)?;
        self.summary_cache.invalidate_all();
        Ok(MutationAck {
            id: custom_space_id.unwrap_or("unassigned").to_string(),
            ok: updated > 0 || keys.is_empty(),
            updated_at_ms: now_epoch_ms(),
        })
    }

    /// Lightweight list of `(platform_id, room_id)` keys allowed by policy for batch live probing.
    pub fn list_follow_refs(
        &self,
        policy: &ContentFilterPolicy,
        is_tv_mode: bool,
    ) -> PrismResult<Vec<(String, String)>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT platform_id, room_id, content_rating_json
                 FROM follows ORDER BY followed_at_ms DESC, platform_id ASC, room_id ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(db_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (platform_id, room_id, rating_json) = row.map_err(db_err)?;
            let rating: ContentRating = serde_json::from_str(&rating_json).map_err(json_err)?;
            if policy.allows(rating, is_tv_mode) {
                out.push((platform_id, room_id));
            }
        }
        Ok(out)
    }

    /// Exports follows respecting the active content filter policy as portable JSON.
    pub fn export_follows_json(
        &self,
        policy: &ContentFilterPolicy,
        is_tv_mode: bool,
    ) -> PrismResult<String> {
        let follows = self.list_follows(policy, is_tv_mode)?;
        serde_json::to_string(&serde_json::json!({
            "schema_version": SCHEMA_VERSION,
            "exported_at_ms": now_epoch_ms(),
            "follows": follows,
        }))
        .map_err(json_err)
    }

    /// Exports a lossless v2 backup bundle containing custom Spaces, Follows, IPTV subscriptions,
    /// non-secret store settings, and optional client UI preferences.
    pub fn export_backup_bundle_json(
        &self,
        policy: &ContentFilterPolicy,
        is_tv_mode: bool,
        client_preferences: Option<serde_json::Value>,
    ) -> PrismResult<String> {
        let spaces = self.list_spaces(policy, is_tv_mode)?;
        let follows = self.list_follows(policy, is_tv_mode)?;
        let iptv_subscriptions = self.list_iptv_subscriptions(policy, is_tv_mode)?;
        let settings = {
            let conn = self.conn.lock();
            let mut stmt = conn
                .prepare("SELECT key, value_json FROM settings ORDER BY key ASC")
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(db_err)?;
            let mut map = BTreeMap::new();
            for r in rows {
                let (k, v) = r.map_err(db_err)?;
                map.insert(k, v);
            }
            map
        };
        let bundle = StoreBackupBundle {
            bundle_version: 2,
            schema_version: SCHEMA_VERSION,
            exported_at_ms: now_epoch_ms(),
            spaces,
            follows,
            iptv_subscriptions,
            settings,
            client_preferences,
        };
        serde_json::to_string_pretty(&bundle).map_err(json_err)
    }

    /// Imports a v2 lossless backup bundle, a v1 `follows`-only export, or a PureLive v5 JSON backup
    /// cleanly without clobbering unrelated records.
    pub fn import_backup_bundle_json(
        &self,
        raw_json: &str,
        policy: &ContentFilterPolicy,
        is_tv_mode: bool,
    ) -> PrismResult<BackupImportSummary> {
        let trimmed = raw_json.trim();
        if trimmed.is_empty() {
            return Err(PrismError::InvalidArgument(
                "backup JSON cannot be empty".to_string(),
            ));
        }
        let parsed: serde_json::Value = serde_json::from_str(trimmed).map_err(json_err)?;
        if parsed.is_array() {
            let rep = crate::import_v5::import_v5_follows_json(self, trimmed)?;
            return Ok(BackupImportSummary {
                spaces_imported: 0,
                follows_imported: rep.imported,
                iptv_imported: 0,
                settings_imported: 0,
                client_preferences: None,
            });
        }

        let looks_like_v5 = parsed.get("favorite").is_some()
            || parsed
                .get("follows")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first())
                .is_some_and(|first| {
                    first.get("siteId").is_some() && first.get("platform_id").is_none()
                });
        if looks_like_v5 {
            let rep = crate::import_v5::import_v5_follows_json(self, trimmed)?;
            return Ok(BackupImportSummary {
                spaces_imported: 0,
                follows_imported: rep.imported,
                iptv_imported: 0,
                settings_imported: 0,
                client_preferences: None,
            });
        }

        let bundle: StoreBackupBundle = serde_json::from_value(parsed).map_err(json_err)?;
        let mut spaces_imported = 0usize;
        let mut follows_imported = 0usize;
        let mut iptv_imported = 0usize;
        let mut settings_imported = 0usize;

        for (idx, space) in bundle.spaces.iter().enumerate() {
            if space.requires_nsfw_opt_in && (!policy.allow_nsfw || is_tv_mode) {
                continue;
            }
            self.upsert_space(space, (100 + idx) as i64)?;
            spaces_imported += 1;
        }
        for follow in &bundle.follows {
            if !policy.allows(follow.content_rating, is_tv_mode) {
                continue;
            }
            self.upsert_follow(follow)?;
            follows_imported += 1;
        }
        for sub in &bundle.iptv_subscriptions {
            if !policy.allows(sub.content_rating, is_tv_mode) {
                continue;
            }
            self.upsert_iptv_subscription(sub)?;
            iptv_imported += 1;
        }
        {
            let conn = self.conn.lock();
            for (k, v) in &bundle.settings {
                if k == KEY_CONTENT_FILTER_POLICY {
                    if let Ok(imported_pol) = serde_json::from_str::<ContentFilterPolicy>(v) {
                        let safe_pol = if is_tv_mode {
                            ContentFilterPolicy {
                                allow_nsfw: false,
                                ..imported_pol
                            }
                        } else {
                            imported_pol
                        };
                        let safe_json = serde_json::to_string(&safe_pol).map_err(json_err)?;
                        conn.execute(
                            "INSERT INTO settings (key, value_json) VALUES (?1, ?2)
                             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
                            params![k, safe_json],
                        )
                        .map_err(db_err)?;
                        settings_imported += 1;
                    }
                    continue;
                }
                conn.execute(
                    "INSERT INTO settings (key, value_json) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
                    params![k, v],
                )
                .map_err(db_err)?;
                settings_imported += 1;
            }
        }
        self.summary_cache.invalidate_all();

        Ok(BackupImportSummary {
            spaces_imported,
            follows_imported,
            iptv_imported,
            settings_imported,
            client_preferences: bundle.client_preferences,
        })
    }

    /// Fetches a single follow record with full `metadata` (detail endpoint separated from lists).
    pub fn get_follow_detail(
        &self,
        platform_id: &str,
        room_id: &str,
    ) -> PrismResult<Option<FollowRecord>> {
        let conn = self.conn.lock();
        let row = conn
            .query_row(
                "SELECT platform_id, room_id, creator_name, title, domain_json, aspect_json,
                        language, content_rating_json, custom_space_id, metadata_json, followed_at_ms
                 FROM follows WHERE platform_id = ?1 AND room_id = ?2",
                params![platform_id, room_id],
                |row| {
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
                },
            )
            .optional()
            .map_err(db_err)?;
        let Some((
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
        )) = row
        else {
            return Ok(None);
        };
        Ok(Some(FollowRecord {
            platform_id,
            room_id,
            creator_name,
            title,
            domain: serde_json::from_str(&domain_json).map_err(json_err)?,
            aspect: serde_json::from_str(&aspect_json).map_err(json_err)?,
            language,
            content_rating: serde_json::from_str(&rating_json).map_err(json_err)?,
            custom_space_id,
            metadata: serde_json::from_str(&metadata_json).map_err(json_err)?,
            followed_at_ms,
        }))
    }

    /// Keyset cursor-paginated lightweight follow summary query (never selects `metadata_json`).
    pub fn list_follows_summary_page(
        &self,
        policy: &ContentFilterPolicy,
        is_tv_mode: bool,
        custom_space_id: Option<&str>,
        cursor: Option<&PageCursor>,
        limit: usize,
    ) -> PrismResult<CursorPage<FollowSummary>> {
        let cap = limit.clamp(1, 200);
        let cache_key = follow_cache_key(policy, is_tv_mode, custom_space_id, cursor, cap);
        let conn = self.conn.lock();
        // Check cache while holding the connection lock so writes invalidate linearizably.
        if let Some(hit) = self.summary_cache.get_page(&cache_key) {
            return Ok(hit);
        }
        let mut fetch_cursor = cursor.cloned();
        let mut items = Vec::with_capacity(cap);

        // Loop with a bounded SQL batch so policy filtering never returns short pages prematurely.
        let mut has_more = false;
        let sql_batch = (cap.saturating_add(1)).min(256) as i64;
        loop {
            let (cur_ts, cur_tie) = match fetch_cursor.as_ref() {
                Some(c) => (Some(c.sort_ts_ms), Some(c.tie_id.as_str())),
                None => (None, None),
            };
            let mut stmt = conn
                .prepare_cached(
                    "SELECT platform_id, room_id, creator_name, title, domain_json, aspect_json,
                            content_rating_json, custom_space_id, followed_at_ms,
                            json_extract(metadata_json, '$.cover_url')
                     FROM follows
                     WHERE (?1 IS NULL OR custom_space_id = ?1)
                       AND (?2 IS NULL OR followed_at_ms < ?2
                            OR (followed_at_ms = ?2 AND (platform_id || ':' || room_id) > ?3))
                     ORDER BY followed_at_ms DESC, platform_id ASC, room_id ASC
                     LIMIT ?4",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map(
                    params![custom_space_id, cur_ts, cur_tie, sql_batch],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, String>(4)?,
                            row.get::<_, String>(5)?,
                            row.get::<_, String>(6)?,
                            row.get::<_, Option<String>>(7)?,
                            row.get::<_, i64>(8)?,
                            row.get::<_, Option<String>>(9)?,
                        ))
                    },
                )
                .map_err(db_err)?;

            let mut fetched = 0usize;
            let mut last_seen: Option<PageCursor> = None;
            let mut filled = false;
            for row in rows {
                fetched += 1;
                let (
                    platform_id,
                    room_id,
                    creator_name,
                    title,
                    domain_json,
                    aspect_json,
                    rating_json,
                    space_id,
                    followed_at_ms,
                    cover_url,
                ) = row.map_err(db_err)?;
                let key = format!("{platform_id}:{room_id}");
                last_seen = Some(PageCursor {
                    sort_ts_ms: followed_at_ms,
                    tie_id: key,
                });
                let content_rating: ContentRating =
                    serde_json::from_str(&rating_json).map_err(json_err)?;
                if !policy.allows(content_rating, is_tv_mode) {
                    continue;
                }
                if items.len() == cap {
                    has_more = true;
                    filled = true;
                    break;
                }
                items.push(FollowSummary {
                    platform_id,
                    room_id,
                    creator_name,
                    title,
                    cover_url: cover_url.filter(|u| !u.trim().is_empty()),
                    domain: serde_json::from_str(&domain_json).map_err(json_err)?,
                    aspect: serde_json::from_str(&aspect_json).map_err(json_err)?,
                    content_rating,
                    custom_space_id: space_id,
                    followed_at_ms,
                });
            }
            if filled || fetched < sql_batch as usize {
                break;
            }
            fetch_cursor = last_seen;
        }

        let next_cursor = if has_more {
            items.last().map(|item| PageCursor {
                sort_ts_ms: item.followed_at_ms,
                tie_id: format!("{}:{}", item.platform_id, item.room_id),
            })
        } else {
            None
        };
        let page = CursorPage {
            items,
            next_cursor,
            has_more,
        };
        self.summary_cache.put_page(cache_key, page.clone());
        Ok(page)
    }

    pub(crate) fn upsert_follows_batch(&self, records: &[FollowRecord]) -> PrismResult<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(db_err)?;
        {
            let mut stmt = tx
                .prepare_cached(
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
                )
                .map_err(db_err)?;
            for record in records {
                let domain_json = serde_json::to_string(&record.domain).map_err(json_err)?;
                let aspect_json = serde_json::to_string(&record.aspect).map_err(json_err)?;
                let rating_json =
                    serde_json::to_string(&record.content_rating).map_err(json_err)?;
                let metadata_json = serde_json::to_string(&record.metadata).map_err(json_err)?;
                stmt.execute(params![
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
                ])
                .map_err(db_err)?;
            }
        }
        tx.commit().map_err(db_err)?;
        self.summary_cache.invalidate_all();
        Ok(())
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
        let _ = self.set_content_filter_policy_ack(policy)?;
        Ok(())
    }

    pub fn set_content_filter_policy_ack(
        &self,
        policy: &ContentFilterPolicy,
    ) -> PrismResult<MutationAck> {
        let json = serde_json::to_string(policy).map_err(json_err)?;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO settings (key, value_json) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
            params![KEY_CONTENT_FILTER_POLICY, json],
        )
        .map_err(db_err)?;
        Ok(MutationAck {
            id: KEY_CONTENT_FILTER_POLICY.to_string(),
            ok: true,
            updated_at_ms: now_epoch_ms(),
        })
    }

    pub fn delete_watch_history_ack(&self, id: &str) -> PrismResult<MutationAck> {
        let conn = self.conn.lock();
        let affected = conn
            .execute("DELETE FROM watch_history WHERE id = ?1", params![id])
            .map_err(db_err)?;
        Ok(MutationAck {
            id: id.to_string(),
            ok: affected > 0,
            updated_at_ms: now_epoch_ms(),
        })
    }

    pub fn clear_watch_history_ack(&self) -> PrismResult<MutationAck> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM watch_history", [])
            .map_err(db_err)?;
        Ok(MutationAck {
            id: "watch_history".to_string(),
            ok: true,
            updated_at_ms: now_epoch_ms(),
        })
    }

    pub fn record_watch_history(&self, entry: &WatchHistoryEntry) -> PrismResult<()> {
        let _ = self.record_watch_history_ack(entry)?;
        Ok(())
    }

    /// Idempotent history upsert keyed by client UUID/ULID (auto-generates a unique ID only if empty).
    pub fn record_watch_history_ack(&self, entry: &WatchHistoryEntry) -> PrismResult<MutationAck> {
        let id = if entry.id.trim().is_empty() {
            generate_fallback_id("hist")
        } else {
            entry.id.trim().to_string()
        };
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO watch_history (
                id, platform_id, room_id, title, creator_name, watched_at_ms, duration_secs
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                title = excluded.title,
                creator_name = excluded.creator_name,
                watched_at_ms = excluded.watched_at_ms,
                duration_secs = excluded.duration_secs",
            params![
                id,
                entry.platform_id,
                entry.room_id,
                entry.title,
                entry.creator_name,
                entry.watched_at_ms,
                entry.duration_secs
            ],
        )
        .map_err(db_err)?;
        Ok(MutationAck {
            id,
            ok: true,
            updated_at_ms: entry.watched_at_ms,
        })
    }

    pub fn recent_history(&self, limit: usize) -> PrismResult<Vec<WatchHistoryEntry>> {
        Ok(self.recent_history_page(None, limit)?.items)
    }

    /// Keyset cursor-paginated watch history query backed by `(watched_at_ms DESC, id DESC)`.
    pub fn recent_history_page(
        &self,
        cursor: Option<&PageCursor>,
        limit: usize,
    ) -> PrismResult<CursorPage<WatchHistoryEntry>> {
        let cap = limit.clamp(1, 200);
        let (cur_ts, cur_id) = match cursor {
            Some(c) => (Some(c.sort_ts_ms), Some(c.tie_id.as_str())),
            None => (None, None),
        };
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT id, platform_id, room_id, title, creator_name, watched_at_ms, duration_secs
                 FROM watch_history
                 WHERE (?1 IS NULL OR watched_at_ms < ?1 OR (watched_at_ms = ?1 AND id < ?2))
                 ORDER BY watched_at_ms DESC, id DESC
                 LIMIT ?3",
            )
            .map_err(db_err)?;

        let rows = stmt
            .query_map(params![cur_ts, cur_id, (cap + 1) as i64], |row| {
                Ok(WatchHistoryEntry {
                    id: row.get(0)?,
                    platform_id: row.get(1)?,
                    room_id: row.get(2)?,
                    title: row.get(3)?,
                    creator_name: row.get(4)?,
                    watched_at_ms: row.get(5)?,
                    duration_secs: row.get(6)?,
                })
            })
            .map_err(db_err)?;

        let mut items = Vec::with_capacity(cap);
        let mut has_more = false;
        for row in rows {
            let entry = row.map_err(db_err)?;
            if items.len() == cap {
                has_more = true;
                break;
            }
            items.push(entry);
        }
        let next_cursor = if has_more {
            items.last().map(|e| PageCursor {
                sort_ts_ms: e.watched_at_ms,
                tie_id: e.id.clone(),
            })
        } else {
            None
        };
        Ok(CursorPage {
            items,
            next_cursor,
            has_more,
        })
    }

    pub fn upsert_iptv_subscription(&self, sub: &IptvSubscriptionRecord) -> PrismResult<()> {
        let _ = self.upsert_iptv_subscription_ack(sub)?;
        Ok(())
    }

    pub fn upsert_iptv_subscription_ack(
        &self,
        sub: &IptvSubscriptionRecord,
    ) -> PrismResult<MutationAck> {
        let rating_json = serde_json::to_string(&sub.content_rating).map_err(json_err)?;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO iptv_subscriptions (id, name, m3u_url, epg_url, content_rating_json, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                m3u_url = excluded.m3u_url,
                epg_url = excluded.epg_url,
                content_rating_json = excluded.content_rating_json,
                updated_at_ms = excluded.updated_at_ms",
            params![
                sub.id,
                sub.name,
                sub.m3u_url,
                sub.epg_url,
                rating_json,
                sub.updated_at_ms
            ],
        )
        .map_err(db_err)?;
        Ok(MutationAck {
            id: sub.id.clone(),
            ok: true,
            updated_at_ms: sub.updated_at_ms,
        })
    }

    pub fn list_iptv_subscriptions_page(
        &self,
        policy: &ContentFilterPolicy,
        is_tv_mode: bool,
        cursor: Option<&PageCursor>,
        limit: usize,
    ) -> PrismResult<CursorPage<IptvSubscriptionRecord>> {
        let cap = limit.clamp(1, 200);
        let mut fetch_cursor = cursor.cloned();
        let mut items = Vec::with_capacity(cap);
        let mut has_more = false;
        let sql_batch = (cap.saturating_add(1)).min(256) as i64;
        let conn = self.conn.lock();
        loop {
            let (cur_ts, cur_id) = match fetch_cursor.as_ref() {
                Some(c) => (Some(c.sort_ts_ms), Some(c.tie_id.as_str())),
                None => (None, None),
            };
            let mut stmt = conn
                .prepare_cached(
                    "SELECT id, name, m3u_url, epg_url, content_rating_json, updated_at_ms
                     FROM iptv_subscriptions
                     WHERE (?1 IS NULL OR updated_at_ms < ?1 OR (updated_at_ms = ?1 AND id > ?2))
                     ORDER BY updated_at_ms DESC, id ASC
                     LIMIT ?3",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map(params![cur_ts, cur_id, sql_batch], |row| {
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

            let mut fetched = 0usize;
            let mut last_seen = None;
            let mut filled = false;
            for row in rows {
                fetched += 1;
                let (id, name, m3u_url, epg_url, rating_json, updated_at_ms) =
                    row.map_err(db_err)?;
                last_seen = Some(PageCursor {
                    sort_ts_ms: updated_at_ms,
                    tie_id: id.clone(),
                });
                let content_rating: ContentRating =
                    serde_json::from_str(&rating_json).map_err(json_err)?;
                if !policy.allows(content_rating, is_tv_mode) {
                    continue;
                }
                if items.len() == cap {
                    has_more = true;
                    filled = true;
                    break;
                }
                items.push(IptvSubscriptionRecord {
                    id,
                    name,
                    m3u_url,
                    epg_url,
                    content_rating,
                    updated_at_ms,
                });
            }
            if filled || fetched < sql_batch as usize {
                break;
            }
            fetch_cursor = last_seen;
        }
        let next_cursor = if has_more {
            items.last().map(|s| PageCursor {
                sort_ts_ms: s.updated_at_ms,
                tie_id: s.id.clone(),
            })
        } else {
            None
        };
        Ok(CursorPage {
            items,
            next_cursor,
            has_more,
        })
    }

    pub fn list_iptv_subscriptions(
        &self,
        policy: &ContentFilterPolicy,
        is_tv_mode: bool,
    ) -> PrismResult<Vec<IptvSubscriptionRecord>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT id, name, m3u_url, epg_url, content_rating_json, updated_at_ms
                 FROM iptv_subscriptions ORDER BY updated_at_ms DESC, id ASC",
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
        let mut out = Vec::new();
        for row in rows {
            let (id, name, m3u_url, epg_url, rating_json, updated_at_ms) = row.map_err(db_err)?;
            let content_rating: ContentRating =
                serde_json::from_str(&rating_json).map_err(json_err)?;
            if !policy.allows(content_rating, is_tv_mode) {
                continue;
            }
            out.push(IptvSubscriptionRecord {
                id,
                name,
                m3u_url,
                epg_url,
                content_rating,
                updated_at_ms,
            });
        }
        Ok(out)
    }

    pub fn delete_iptv_subscription(&self, id: &str) -> PrismResult<bool> {
        Ok(self.delete_iptv_subscription_ack(id)?.ok)
    }

    pub fn delete_iptv_subscription_ack(&self, id: &str) -> PrismResult<MutationAck> {
        let conn = self.conn.lock();
        let affected = conn
            .execute("DELETE FROM iptv_subscriptions WHERE id = ?1", params![id])
            .map_err(db_err)?;
        Ok(MutationAck {
            id: id.to_string(),
            ok: affected > 0,
            updated_at_ms: now_epoch_ms(),
        })
    }

    pub fn upsert_plugin_record_ack(&self, plugin: &PluginRecord) -> PrismResult<MutationAck> {
        let rating_json = serde_json::to_string(&plugin.content_rating).map_err(json_err)?;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO plugins (
                id, name, version, sha256_hex, enabled, source_url, content_rating_json,
                manifest_json, script_source, updated_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                version = excluded.version,
                sha256_hex = excluded.sha256_hex,
                enabled = excluded.enabled,
                source_url = excluded.source_url,
                content_rating_json = excluded.content_rating_json,
                manifest_json = excluded.manifest_json,
                script_source = excluded.script_source,
                updated_at_ms = excluded.updated_at_ms",
            params![
                plugin.id,
                plugin.name,
                plugin.version,
                plugin.sha256_hex,
                i64::from(plugin.enabled),
                plugin.source_url,
                rating_json,
                plugin.manifest_json,
                plugin.script_source,
                plugin.updated_at_ms
            ],
        )
        .map_err(db_err)?;
        Ok(MutationAck {
            id: plugin.id.clone(),
            ok: true,
            updated_at_ms: plugin.updated_at_ms,
        })
    }

    pub fn set_plugin_enabled_ack(&self, id: &str, enabled: bool) -> PrismResult<MutationAck> {
        let ts = now_epoch_ms();
        let conn = self.conn.lock();
        let affected = conn
            .execute(
                "UPDATE plugins SET enabled = ?2, updated_at_ms = ?3 WHERE id = ?1",
                params![id, i64::from(enabled), ts],
            )
            .map_err(db_err)?;
        Ok(MutationAck {
            id: id.to_string(),
            ok: affected > 0,
            updated_at_ms: ts,
        })
    }

    pub fn list_plugin_records(
        &self,
        policy: &ContentFilterPolicy,
        is_tv_mode: bool,
    ) -> PrismResult<Vec<PluginRecord>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare_cached(
                "SELECT id, name, version, sha256_hex, enabled, source_url, content_rating_json,
                        manifest_json, script_source, updated_at_ms
                 FROM plugins ORDER BY updated_at_ms DESC, id ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, i64>(9)?,
                ))
            })
            .map_err(db_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (
                id,
                name,
                version,
                sha256_hex,
                enabled,
                source_url,
                rating_json,
                manifest_json,
                script_source,
                updated_at_ms,
            ) = row.map_err(db_err)?;
            let content_rating: ContentRating =
                serde_json::from_str(&rating_json).map_err(json_err)?;
            if !policy.allows(content_rating, is_tv_mode) {
                continue;
            }
            out.push(PluginRecord {
                id,
                name,
                version,
                sha256_hex,
                enabled: enabled != 0,
                source_url,
                content_rating,
                manifest_json,
                script_source,
                updated_at_ms,
            });
        }
        Ok(out)
    }

    pub fn delete_plugin_record_ack(&self, id: &str) -> PrismResult<MutationAck> {
        let conn = self.conn.lock();
        let affected = conn
            .execute("DELETE FROM plugins WHERE id = ?1", params![id])
            .map_err(db_err)?;
        Ok(MutationAck {
            id: id.to_string(),
            ok: affected > 0,
            updated_at_ms: now_epoch_ms(),
        })
    }

    pub(crate) fn put_encrypted_credential(
        &self,
        account_key: &str,
        nonce_hex: &str,
        ciphertext_hex: &str,
        status: &str,
        updated_at_ms: i64,
    ) -> PrismResult<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO credentials (account_key, nonce_hex, ciphertext_hex, status, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(account_key) DO UPDATE SET
                nonce_hex = excluded.nonce_hex,
                ciphertext_hex = excluded.ciphertext_hex,
                status = excluded.status,
                updated_at_ms = excluded.updated_at_ms",
            params![account_key, nonce_hex, ciphertext_hex, status, updated_at_ms],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub(crate) fn get_encrypted_credential(
        &self,
        account_key: &str,
    ) -> PrismResult<Option<(String, String)>> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT nonce_hex, ciphertext_hex FROM credentials WHERE account_key = ?1",
            params![account_key],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(db_err)
    }

    pub(crate) fn get_encrypted_credential_status(
        &self,
        account_key: &str,
    ) -> PrismResult<Option<(String, i64)>> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT status, updated_at_ms FROM credentials WHERE account_key = ?1",
            params![account_key],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()
        .map_err(db_err)
    }

    pub(crate) fn update_credential_status(
        &self,
        account_key: &str,
        status: &str,
        updated_at_ms: i64,
    ) -> PrismResult<bool> {
        let conn = self.conn.lock();
        let affected = conn
            .execute(
                "UPDATE credentials SET status = ?2, updated_at_ms = ?3 WHERE account_key = ?1",
                params![account_key, status, updated_at_ms],
            )
            .map_err(db_err)?;
        Ok(affected > 0)
    }

    pub(crate) fn list_credential_metadata(&self) -> PrismResult<Vec<(String, String, i64)>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT account_key, status, updated_at_ms FROM credentials ORDER BY account_key ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(db_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(db_err)?);
        }
        Ok(out)
    }

    pub(crate) fn delete_encrypted_credential(&self, account_key: &str) -> PrismResult<()> {
        let conn = self.conn.lock();
        conn.execute(
            "DELETE FROM credentials WHERE account_key = ?1",
            params![account_key],
        )
        .map_err(db_err)?;
        Ok(())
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
                id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_string(),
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
        assert_eq!(hist[0].id, "01ARZ3NDEKTSV4RRFFQ69G5FAV");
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
                            id: format!("hist_{tid}_{i}"),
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

    #[test]
    fn iptv_subscriptions_crud_respects_content_policy() {
        let store = PrismStore::open_in_memory().unwrap();
        let pub_sub = IptvSubscriptionRecord {
            id: "pub_hd".to_string(),
            name: "公共高清".to_string(),
            m3u_url: "https://example.invalid/public.m3u".to_string(),
            epg_url: "https://example.invalid/epg.xml".to_string(),
            content_rating: ContentRating::General,
            updated_at_ms: 100,
        };
        let priv_sub = IptvSubscriptionRecord {
            id: "priv_test".to_string(),
            name: "私密测试".to_string(),
            m3u_url: "https://example.invalid/private.m3u".to_string(),
            epg_url: String::new(),
            content_rating: ContentRating::Nsfw,
            updated_at_ms: 200,
        };
        store.upsert_iptv_subscription(&pub_sub).unwrap();
        store.upsert_iptv_subscription(&priv_sub).unwrap();

        let default_policy = ContentFilterPolicy::default();
        assert_eq!(
            store
                .list_iptv_subscriptions(&default_policy, false)
                .unwrap()
                .len(),
            1
        );
        let opted_in = ContentFilterPolicy {
            allow_nsfw: true,
            ..default_policy
        };
        assert_eq!(
            store
                .list_iptv_subscriptions(&opted_in, false)
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            store
                .list_iptv_subscriptions(&opted_in, true)
                .unwrap()
                .len(),
            1
        );
        assert!(store.delete_iptv_subscription("pub_hd").unwrap());
        assert_eq!(
            store
                .list_iptv_subscriptions(&default_policy, false)
                .unwrap()
                .len(),
            0
        );
    }

    #[test]
    fn cursor_pagination_idempotent_ulid_and_v2_migration_work() {
        let store = PrismStore::open_in_memory().unwrap();
        let policy = ContentFilterPolicy::default();
        for i in 0..5 {
            let mut meta = BTreeMap::new();
            meta.insert("blob".to_string(), "x".repeat(256));
            let ack = store
                .upsert_follow_ack(&FollowRecord {
                    platform_id: "bilibili".to_string(),
                    room_id: format!("r{i}"),
                    creator_name: format!("Host {i}"),
                    title: format!("Title {i}"),
                    domain: ContentDomain::TalkPodcast,
                    aspect: AspectProfile::Auto,
                    language: None,
                    content_rating: ContentRating::General,
                    custom_space_id: Some("talk".to_string()),
                    metadata: meta,
                    followed_at_ms: if i < 2 { 100 } else { 200 },
                })
                .unwrap();
            assert!(ack.ok);
        }
        let p1 = store
            .list_follows_summary_page(&policy, false, Some("talk"), None, 2)
            .unwrap();
        assert_eq!(p1.items.len(), 2);
        assert!(p1.has_more);
        let p2 = store
            .list_follows_summary_page(&policy, false, Some("talk"), p1.next_cursor.as_ref(), 2)
            .unwrap();
        assert_eq!(p2.items.len(), 2);
        assert!(p2.has_more);
        let p3 = store
            .list_follows_summary_page(&policy, false, Some("talk"), p2.next_cursor.as_ref(), 2)
            .unwrap();
        assert_eq!(p3.items.len(), 1);
        assert!(!p3.has_more);

        // Detail endpoint keeps full metadata separated from summary list
        let detail = store.get_follow_detail("bilibili", "r0").unwrap().unwrap();
        assert_eq!(detail.metadata.get("blob").map(String::len), Some(256));

        // Idempotent ULID history upsert does not duplicate on retry
        let e = WatchHistoryEntry {
            id: "01J00000000000000000000001".to_string(),
            platform_id: "bilibili".to_string(),
            room_id: "r0".to_string(),
            title: "First".to_string(),
            creator_name: "Host 0".to_string(),
            watched_at_ms: 500,
            duration_secs: 10,
        };
        let a1 = store.record_watch_history_ack(&e).unwrap();
        let mut e2 = e.clone();
        e2.duration_secs = 99;
        let a2 = store.record_watch_history_ack(&e2).unwrap();
        assert_eq!(a1.id, a2.id);
        let hist = store.recent_history_page(None, 10).unwrap();
        assert_eq!(hist.items.len(), 1);
        assert_eq!(hist.items[0].duration_secs, 99);

        // Legacy v2 INTEGER AUTOINCREMENT watch_history migrates cleanly to TEXT primary key
        let tmp = std::env::temp_dir().join(format!("prism_v2_mig_{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        {
            let conn = Connection::open(&tmp).unwrap();
            conn.execute_batch(
                "CREATE TABLE watch_history (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    platform_id TEXT NOT NULL,
                    room_id TEXT NOT NULL,
                    title TEXT NOT NULL,
                    creator_name TEXT NOT NULL,
                    watched_at_ms INTEGER NOT NULL,
                    duration_secs INTEGER NOT NULL DEFAULT 0
                 );
                 INSERT INTO watch_history (platform_id, room_id, title, creator_name, watched_at_ms, duration_secs)
                 VALUES ('douyu', '999', 'Old', 'Anchor', 12345, 77);",
            )
            .unwrap();
        }
        let migrated = PrismStore::open(&tmp).unwrap();
        let rows = migrated.recent_history_page(None, 10).unwrap().items;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "1");
        assert_eq!(rows[0].duration_secs, 77);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn lru_cache_bulk_move_export_history_clear_and_plugins_work() {
        let cache = Arc::new(LruFollowSummaryCache::new(2, Duration::from_secs(30)));
        let store = PrismStore::open_in_memory_with_cache(Arc::clone(&cache) as _).unwrap();
        let policy = ContentFilterPolicy::default();

        for i in 0..2 {
            store
                .upsert_follow_ack(&FollowRecord {
                    platform_id: "bilibili".to_string(),
                    room_id: format!("c{i}"),
                    creator_name: format!("Creator {i}"),
                    title: format!("Title {i}"),
                    domain: ContentDomain::MusicPerformance,
                    aspect: AspectProfile::Auto,
                    language: None,
                    content_rating: if i == 1 {
                        ContentRating::Nsfw
                    } else {
                        ContentRating::General
                    },
                    custom_space_id: Some("music_stage".to_string()),
                    metadata: BTreeMap::new(),
                    followed_at_ms: 100 + i,
                })
                .unwrap();
        }
        assert!(cache.is_empty());
        let p1 = store
            .list_follows_summary_page(&policy, false, Some("music_stage"), None, 10)
            .unwrap();
        assert_eq!(p1.items.len(), 1);
        assert_eq!(cache.len(), 1);

        // Moving invalidates cache cleanly
        let move_ack = store
            .move_follows_to_space_ack(
                &[("bilibili".to_string(), "c0".to_string())],
                Some("travel"),
            )
            .unwrap();
        assert!(move_ack.ok);
        assert!(cache.is_empty());
        assert_eq!(
            store
                .list_follows_summary_page(&policy, false, Some("travel"), None, 10)
                .unwrap()
                .items
                .len(),
            1
        );

        // Export respects content policy
        let exported = store.export_follows_json(&policy, false).unwrap();
        assert!(exported.contains("\"c0\""));
        assert!(!exported.contains("\"c1\""));

        // History delete + clear
        store
            .record_watch_history_ack(&WatchHistoryEntry {
                id: "h1".to_string(),
                platform_id: "bilibili".to_string(),
                room_id: "c0".to_string(),
                title: "A".to_string(),
                creator_name: "C".to_string(),
                watched_at_ms: 10,
                duration_secs: 5,
            })
            .unwrap();
        store
            .record_watch_history_ack(&WatchHistoryEntry {
                id: "h2".to_string(),
                platform_id: "bilibili".to_string(),
                room_id: "c0".to_string(),
                title: "B".to_string(),
                creator_name: "C".to_string(),
                watched_at_ms: 20,
                duration_secs: 8,
            })
            .unwrap();
        assert!(store.delete_watch_history_ack("h1").unwrap().ok);
        assert_eq!(store.recent_history_page(None, 10).unwrap().items.len(), 1);
        assert!(store.clear_watch_history_ack().unwrap().ok);
        assert!(store
            .recent_history_page(None, 10)
            .unwrap()
            .items
            .is_empty());

        // Plugin registry CRUD respects policy & TV safe lock
        store
            .upsert_plugin_record_ack(&PluginRecord {
                id: "demo.public".to_string(),
                name: "Demo Public".to_string(),
                version: "1.0.0".to_string(),
                sha256_hex: "ab".repeat(32),
                enabled: true,
                source_url: Some("https://example.com/plugin.json".to_string()),
                content_rating: ContentRating::General,
                manifest_json: r#"{"id":"demo.public"}"#.to_string(),
                script_source: "globalThis.getRoomInfo = (r) => ({title: r});".to_string(),
                updated_at_ms: 100,
            })
            .unwrap();
        store
            .upsert_plugin_record_ack(&PluginRecord {
                id: "demo.private".to_string(),
                name: "Demo Private".to_string(),
                version: "1.0.0".to_string(),
                sha256_hex: "cd".repeat(32),
                enabled: true,
                source_url: None,
                content_rating: ContentRating::Nsfw,
                manifest_json: String::new(),
                script_source: String::new(),
                updated_at_ms: 200,
            })
            .unwrap();
        let pub_plugins = store.list_plugin_records(&policy, false).unwrap();
        assert_eq!(pub_plugins.len(), 1);
        assert_eq!(pub_plugins[0].manifest_json, r#"{"id":"demo.public"}"#);
        assert!(!pub_plugins[0].script_source.is_empty());
        assert!(
            store
                .set_plugin_enabled_ack("demo.public", false)
                .unwrap()
                .ok
        );
        assert!(!store.list_plugin_records(&policy, false).unwrap()[0].enabled);
        assert!(store.delete_plugin_record_ack("demo.public").unwrap().ok);

        // LRU eviction keeps capacity bounded
        cache.invalidate_all();
        cache.put_page("k1".to_string(), p1.clone());
        cache.put_page("k2".to_string(), p1.clone());
        let _ = cache.get_page("k1");
        cache.put_page("k3".to_string(), p1);
        assert_eq!(cache.len(), 2);
        assert!(cache.get_page("k1").is_some());
        assert!(cache.get_page("k2").is_none());
    }

    #[test]
    fn delete_space_clears_dangling_custom_space_id_atomically() {
        let store = PrismStore::open_in_memory().unwrap();
        let policy = ContentFilterPolicy::default();
        store
            .upsert_space_ack(
                &SpaceCollection {
                    id: "esports_custom".to_string(),
                    name: "赛事空间".to_string(),
                    icon: "trophy".to_string(),
                    domains: vec![],
                    pinned_room_keys: vec![],
                    requires_nsfw_opt_in: false,
                },
                10,
            )
            .unwrap();
        store
            .upsert_follow_ack(&FollowRecord {
                platform_id: "bilibili".to_string(),
                room_id: "778899".to_string(),
                creator_name: "赛事主舞台".to_string(),
                title: "总决赛".to_string(),
                domain: ContentDomain::MusicPerformance,
                aspect: AspectProfile::Landscape16x9,
                language: None,
                content_rating: ContentRating::General,
                custom_space_id: Some("esports_custom".to_string()),
                metadata: BTreeMap::new(),
                followed_at_ms: 1_700_000_000_000,
            })
            .unwrap();

        assert!(store.delete_space_ack("esports_custom").unwrap().ok);
        let page = store
            .list_follows_summary_page(&policy, false, None, None, 10)
            .unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(
            page.items[0].custom_space_id, None,
            "deleting a custom space must atomically reset custom_space_id to NULL"
        );
    }

    #[test]
    fn backup_bundle_v2_roundtrips_spaces_follows_iptv_prefs_and_imports_v5_legacy() {
        let src = PrismStore::open_in_memory().unwrap();
        let full_policy = ContentFilterPolicy {
            allow_nsfw: true,
            ..ContentFilterPolicy::default()
        };
        src.set_content_filter_policy_ack(&full_policy).unwrap();
        src.upsert_space_ack(
            &SpaceCollection {
                id: "sp_music".to_string(),
                name: "深夜听歌".to_string(),
                icon: "music".to_string(),
                domains: vec![],
                pinned_room_keys: vec![],
                requires_nsfw_opt_in: false,
            },
            5,
        )
        .unwrap();
        src.upsert_follow_ack(&FollowRecord {
            platform_id: "douyu".to_string(),
            room_id: "12345".to_string(),
            creator_name: "夜航电台".to_string(),
            title: "无损民谣".to_string(),
            domain: ContentDomain::MusicPerformance,
            aspect: AspectProfile::Landscape16x9,
            language: Some("zh".to_string()),
            content_rating: ContentRating::General,
            custom_space_id: Some("sp_music".to_string()),
            metadata: BTreeMap::new(),
            followed_at_ms: 1_700_000_100_000,
        })
        .unwrap();
        src.upsert_iptv_subscription_ack(&IptvSubscriptionRecord {
            id: "iptv_main".to_string(),
            name: "家庭宽带 IPTV".to_string(),
            m3u_url: "https://iptv.example.org/channels.m3u".to_string(),
            epg_url: "https://iptv.example.org/epg.xml.gz".to_string(),
            content_rating: ContentRating::General,
            updated_at_ms: 1_700_000_200_000,
        })
        .unwrap();

        let prefs_val = serde_json::json!({
            "aesthetic": "obsidianCinema",
            "favoriteIptvUrls": ["https://iptv.example.org/cctv1.m3u8"],
            "danmaku": { "fontSize": 18.0, "blockedKeywords": ["剧透"] }
        });
        let bundle_json = src
            .export_backup_bundle_json(&full_policy, false, Some(prefs_val.clone()))
            .unwrap();

        let dst = PrismStore::open_in_memory().unwrap();
        let summary = dst
            .import_backup_bundle_json(&bundle_json, &ContentFilterPolicy::default(), false)
            .unwrap();
        assert_eq!(summary.follows_imported, 1);
        assert!(summary.spaces_imported >= 1);
        assert_eq!(summary.iptv_imported, 1);
        assert_eq!(summary.client_preferences, Some(prefs_val));
        assert_eq!(
            dst.list_follows_summary_page(
                &ContentFilterPolicy::default(),
                false,
                Some("sp_music"),
                None,
                10
            )
            .unwrap()
            .items
            .len(),
            1
        );
        assert_eq!(
            dst.list_iptv_subscriptions(&ContentFilterPolicy::default(), false)
                .unwrap()
                .len(),
            1
        );

        // Legacy v5 array JSON also imports cleanly via import_backup_bundle_json
        let legacy_v5 =
            r#"[{"platform":"huya","room_id":"88001","name":"老兵直播","title":"怀旧"}]"#;
        let legacy_sum = dst
            .import_backup_bundle_json(legacy_v5, &ContentFilterPolicy::default(), false)
            .unwrap();
        assert_eq!(legacy_sum.follows_imported, 1);
    }
}
