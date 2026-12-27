//! Local SQLite (WAL) persistence, diversified Spaces, follows, settings (including
//! optional private mode filter), IPTV subscriptions, encrypted credential vault & sessions,
//! watch history, and one-way v5 JSON import.

pub mod db;
pub mod import_v5;
pub mod session;
pub mod vault;

pub use db::{
    BackupImportSummary, FollowRecord, FollowSummary, FollowSummaryCache, IptvSubscriptionRecord,
    LruFollowSummaryCache, NoopFollowSummaryCache, PluginRecord, PrismStore, StoreBackupBundle,
    WatchHistoryEntry,
};
pub use import_v5::{import_v5_follows_json, import_v5_follows_json_with_progress, ImportReport};
pub use session::{
    account_key, host_matches_domain, parse_netscape_cookies, sanitize_cookie_header,
    url_allows_cookie_for_domains, SessionManager, DEFAULT_PROFILE,
};
pub use vault::EncryptedSqliteVault;

use prism_core_types::{ContentDomain, SpaceCollection};

/// Returns default diversified Spaces for first-run onboarding.
pub fn default_spaces() -> Vec<SpaceCollection> {
    vec![
        SpaceCollection {
            id: "all".to_string(),
            name: "全部".to_string(),
            icon: "sparkles".to_string(),
            domains: vec![],
            pinned_room_keys: vec![],
            requires_nsfw_opt_in: false,
        },
        SpaceCollection {
            id: "travel".to_string(),
            name: "旅行户外".to_string(),
            icon: "map".to_string(),
            domains: vec![ContentDomain::TravelOutdoor, ContentDomain::SlowLive],
            pinned_room_keys: vec![],
            requires_nsfw_opt_in: false,
        },
        SpaceCollection {
            id: "music_stage".to_string(),
            name: "音乐与舞台".to_string(),
            icon: "music.note".to_string(),
            domains: vec![ContentDomain::MusicPerformance, ContentDomain::DanceStage],
            pinned_room_keys: vec![],
            requires_nsfw_opt_in: false,
        },
        SpaceCollection {
            id: "gaming".to_string(),
            name: "游戏电竞".to_string(),
            icon: "gamecontroller".to_string(),
            domains: vec![ContentDomain::GamingEsports],
            pinned_room_keys: vec![],
            requires_nsfw_opt_in: false,
        },
        SpaceCollection {
            id: "tv".to_string(),
            name: "电视频道".to_string(),
            icon: "tv".to_string(),
            domains: vec![ContentDomain::LiveTv],
            pinned_room_keys: vec![],
            requires_nsfw_opt_in: false,
        },
    ]
}
