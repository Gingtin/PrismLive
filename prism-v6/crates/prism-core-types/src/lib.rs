//! Extensible multi-genre domain ontology for PrismLive v6.
//!
//! Designed to treat travel/outdoor, music, dance, gaming, talk/podcast,
//! live TV/IPTV, slow-live cameras, and future community plugin archetypes
//! as first-class citizens without gaming-specific assumptions.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Unified error taxonomy shared across all core crates.
#[derive(Debug, Error)]
pub enum PrismError {
    #[error("network error: {0}")]
    Network(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("stream unavailable: {0}")]
    StreamUnavailable(String),
    #[error("login required: {0}")]
    NeedsLogin(String),
    #[error("rate limited: {0}")]
    RateLimited(String),
    #[error("blocked by security/SSRF policy: {0}")]
    SecurityPolicy(String),
    #[error("platform parse error ({platform}): {message}")]
    Parse { platform: String, message: String },
    #[error("plugin sandbox error: {0}")]
    Plugin(String),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("recording error: {0}")]
    Record(String),
    #[error("credential vault error: {0}")]
    Credential(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
}

pub type PrismResult<T> = Result<T, PrismError>;

/// Structured, serializable error contract designed for precise optimistic-UI rollback
/// and typed error handling across FFI / IPC boundaries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(tag = "code", content = "detail", rename_all = "snake_case")]
pub enum AppError {
    #[error("validation error: {0}")]
    Validation(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("auth required: {0}")]
    AuthRequired(String),
    #[error("rate limited: {0}")]
    RateLimited(String),
    #[error("security policy blocked: {0}")]
    SecurityPolicy(String),
    #[error("stream unavailable: {0}")]
    StreamUnavailable(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("parse error ({platform}): {message}")]
    Parse { platform: String, message: String },
    #[error("plugin error: {0}")]
    Plugin(String),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("credential error: {0}")]
    Credential(String),
    #[error("cancelled: {0}")]
    Cancelled(String),
}

impl AppError {
    /// Whether retrying the operation later may succeed without user intervention.
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Network(_) | Self::RateLimited(_))
    }

    /// Whether the UI should prompt the user to authenticate or refresh cookies.
    pub fn requires_auth(&self) -> bool {
        matches!(self, Self::AuthRequired(_) | Self::Credential(_))
    }

    /// Whether the request was intentionally aborted (e.g. rapid card toggle or navigation).
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled(_))
    }
}

impl From<PrismError> for AppError {
    fn from(err: PrismError) -> Self {
        match err {
            PrismError::Network(m) => Self::Network(m),
            PrismError::NotFound(m) => Self::NotFound(m),
            PrismError::StreamUnavailable(m) => Self::StreamUnavailable(m),
            PrismError::NeedsLogin(m) => Self::AuthRequired(m),
            PrismError::RateLimited(m) => Self::RateLimited(m),
            PrismError::SecurityPolicy(m) => Self::SecurityPolicy(m),
            PrismError::Parse { platform, message } => Self::Parse { platform, message },
            PrismError::Plugin(m) => Self::Plugin(m),
            PrismError::Storage(m) => Self::Storage(m),
            PrismError::Record(m) => Self::Io(m),
            PrismError::Credential(m) => Self::Credential(m),
            PrismError::InvalidArgument(m) => Self::Validation(m),
        }
    }
}

/// Lightweight acknowledgment returned by idempotent create/update/delete mutations
/// so optimistic UIs never need to re-fetch entire tables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MutationAck {
    pub id: String,
    pub ok: bool,
    pub updated_at_ms: i64,
}

/// Keyset pagination cursor pairing a sort timestamp with a deterministic tie-breaker ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageCursor {
    pub sort_ts_ms: i64,
    pub tie_id: String,
}

/// Generic cursor-paginated list response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorPage<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<PageCursor>,
    pub has_more: bool,
}

/// Streaming progress payload for long-running background operations (>200ms).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressEvent {
    pub task_id: String,
    pub stage: String,
    pub current: usize,
    pub total: usize,
    pub message: String,
    pub done: bool,
}

/// Lightweight room identity reference for batch live-status polling and bulk moves.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FollowRef {
    pub platform_id: String,
    pub room_id: String,
}

/// Single room result returned by bounded-concurrency live-status batch probing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveStatusSnapshot {
    pub platform_id: String,
    pub room_id: String,
    pub is_live: bool,
    pub title: String,
    pub creator_name: String,
    pub viewer_count: u64,
    pub cover_url: Option<String>,
    pub checked_at_ms: i64,
    pub error: Option<AppError>,
}

/// Unified asynchronous backend-to-UI event envelope (compatible with FRB `StreamSink`
/// and Tauri `Channel` without locking the Rust core to any single UI shell).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum AppEvent {
    RelayFailover {
        session_id: String,
        from_line_id: String,
        to_line_id: String,
        reason: String,
    },
    RelayError {
        session_id: String,
        message: String,
    },
    RecordingStateChanged {
        session_id: String,
        active: bool,
        message: String,
    },
    KeepAliveDropped {
        handle_id: u64,
        platform_id: String,
        reason: String,
    },
    AuthExpired {
        platform_id: String,
        profile_id: String,
        challenge: AuthChallenge,
    },
    LiveStatusDelta {
        platform_id: String,
        room_id: String,
        is_live: bool,
        title: String,
        #[serde(default)]
        creator_name: String,
        #[serde(default)]
        cover_url: Option<String>,
        viewer_count: u64,
        checked_at_ms: i64,
    },
    TaskProgress(ProgressEvent),
}

/// High-level content archetype. Extensible via `Custom(String)` so new
/// verticals never require breaking schema migrations.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ContentDomain {
    TravelOutdoor,
    MusicPerformance,
    DanceStage,
    GamingEsports,
    TalkPodcast,
    LiveTv,
    SlowLive,
    Custom(String),
}

/// Native video/audio presentation aspect profile.
/// `Auto` infers from cover ratio in lists and locks once stream metadata arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AspectProfile {
    Auto,
    Landscape16x9,
    Portrait9x16,
    Ultrawide,
    AudioOnly,
}

/// Content rating metadata for optional user-controlled filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentRating {
    #[default]
    General,
    Mature,
    Nsfw,
}

/// User-configurable content visibility policy (private mode off by default).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentFilterPolicy {
    pub allow_mature: bool,
    pub allow_nsfw: bool,
    pub blur_nsfw_thumbnails: bool,
    /// When enabled, TV / living-room mode enforces General-only regardless of mobile/desktop toggle.
    pub tv_safe_lock: bool,
}

impl Default for ContentFilterPolicy {
    fn default() -> Self {
        Self {
            allow_mature: true,
            allow_nsfw: false,
            blur_nsfw_thumbnails: true,
            tv_safe_lock: true,
        }
    }
}

impl ContentFilterPolicy {
    pub fn allows(&self, rating: ContentRating, is_tv_mode: bool) -> bool {
        if is_tv_mode && self.tv_safe_lock {
            return matches!(rating, ContentRating::General);
        }
        match rating {
            ContentRating::General => true,
            ContentRating::Mature => self.allow_mature,
            ContentRating::Nsfw => self.allow_nsfw,
        }
    }
}

/// Audio processing & background playback preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioProfile {
    Standard,
    HiFiMusic,
    VoiceClarity,
    LowLatency,
}

/// Default danmaku presentation density for a scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DanmakuMode {
    Off,
    DrawerOnly,
    Subtle,
    FullFlying,
}

/// Adaptive playback preset derived from a stream's `ContentDomain` and `AspectProfile`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScenePreset {
    pub aspect: AspectProfile,
    pub audio: AudioProfile,
    pub danmaku: DanmakuMode,
    pub prefer_low_latency: bool,
    pub allow_audio_only_background: bool,
    pub hide_gift_banners: bool,
}

impl ScenePreset {
    /// Computes sensible, non-gaming-biased defaults for any content domain.
    pub fn for_domain(domain: &ContentDomain, aspect: AspectProfile) -> Self {
        match domain {
            ContentDomain::TravelOutdoor | ContentDomain::SlowLive => Self {
                aspect,
                audio: AudioProfile::Standard,
                danmaku: DanmakuMode::Subtle,
                prefer_low_latency: false,
                allow_audio_only_background: true,
                hide_gift_banners: true,
            },
            ContentDomain::MusicPerformance => Self {
                aspect,
                audio: AudioProfile::HiFiMusic,
                danmaku: DanmakuMode::DrawerOnly,
                prefer_low_latency: false,
                allow_audio_only_background: true,
                hide_gift_banners: true,
            },
            ContentDomain::DanceStage => Self {
                aspect,
                audio: AudioProfile::HiFiMusic,
                danmaku: DanmakuMode::Subtle,
                prefer_low_latency: false,
                allow_audio_only_background: false,
                hide_gift_banners: true,
            },
            ContentDomain::GamingEsports => Self {
                aspect,
                audio: AudioProfile::LowLatency,
                danmaku: DanmakuMode::FullFlying,
                prefer_low_latency: true,
                allow_audio_only_background: false,
                hide_gift_banners: false,
            },
            ContentDomain::TalkPodcast => Self {
                aspect,
                audio: AudioProfile::VoiceClarity,
                danmaku: DanmakuMode::DrawerOnly,
                prefer_low_latency: false,
                allow_audio_only_background: true,
                hide_gift_banners: true,
            },
            ContentDomain::LiveTv => Self {
                aspect,
                audio: AudioProfile::Standard,
                danmaku: DanmakuMode::Off,
                prefer_low_latency: true,
                allow_audio_only_background: true,
                hide_gift_banners: true,
            },
            ContentDomain::Custom(_) => Self {
                aspect,
                audio: AudioProfile::Standard,
                danmaku: DanmakuMode::Subtle,
                prefer_low_latency: false,
                allow_audio_only_background: true,
                hide_gift_banners: true,
            },
        }
    }
}

/// Platform-agnostic media stream format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamFormat {
    Flv,
    Hls,
    Mp4,
    Other,
}

/// Playable quality tier exposed by a live room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayQuality {
    pub id: String,
    pub label: String,
    pub sort_order: i32,
    pub codec: Option<String>,
}

/// Playable stream CDN line with required request headers and optional URL expiry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayLine {
    pub line_id: String,
    pub url: String,
    pub format: StreamFormat,
    pub codec: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub expires_at_ms: Option<i64>,
}

/// Resolved playback qualities and ordered CDN lines for a live room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayResolution {
    pub platform_id: String,
    pub room_id: String,
    pub applied_quality_id: String,
    pub qualities: Vec<PlayQuality>,
    pub lines: Vec<PlayLine>,
}

/// Danmaku WebSocket connection endpoint and credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DanmakuEndpoint {
    pub platform_id: String,
    pub room_id: String,
    pub urls: Vec<String>,
    pub token: String,
    pub uid: u64,
    pub buvid: String,
    pub headers: BTreeMap<String, String>,
}

/// Paginated list of live rooms returned by popular or search APIs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveRoomPage {
    pub rooms: Vec<RoomSnapshot>,
    pub has_more: bool,
}

/// Platform-agnostic live room / channel snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomSnapshot {
    pub platform_id: String,
    pub room_id: String,
    pub title: String,
    pub creator_name: String,
    pub cover_url: Option<String>,
    pub is_live: bool,
    pub domain: ContentDomain,
    pub aspect: AspectProfile,
    pub language: Option<String>,
    pub content_rating: ContentRating,
    pub tags: Vec<String>,
    /// Extensible key-value metadata (e.g. location/city for travel, song title for music, EPG for TV).
    pub metadata: BTreeMap<String, String>,
}

/// Priority classification for danmaku backpressure lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DanmakuKind {
    Chat,
    Highlight,
    SuperChat,
    Gift,
    System,
}

/// Compact danmaku event emitted in frame-paced batches to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DanmakuEvent {
    pub id: u64,
    pub kind: DanmakuKind,
    pub sender: String,
    pub text: String,
    pub color_rgb: u32,
    pub repeat_count: u32,
    pub timestamp_ms: u64,
}

/// User-curated Space / Collection mixing any platforms, genres, or IPTV channels.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpaceCollection {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub domains: Vec<ContentDomain>,
    pub pinned_room_keys: Vec<String>,
    /// Optional flag so a private-mode Space is hidden unless private mode is enabled.
    pub requires_nsfw_opt_in: bool,
}

/// Health status of a platform account cookie / session token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialStatus {
    Missing,
    Valid,
    ExpiringSoon,
    Expired,
}

/// Non-secret metadata for a stored account session (safe for UI/CLI listing).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSessionMeta {
    pub account_key: String,
    pub platform_id: String,
    pub profile_id: String,
    pub status: CredentialStatus,
    pub updated_at_ms: i64,
}

/// Data-driven login specification consumed by visible Android WebView / Windows WebView2
/// sign-in sheets so users authenticate directly with their own verified accounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthLoginSpec {
    pub platform_id: String,
    pub login_url: String,
    pub cookie_domains: Vec<String>,
    pub required_cookie_names: Vec<String>,
    pub success_url_hints: Vec<String>,
    pub user_agent: String,
    pub private_mode_required: bool,
}

/// Structured auth prompt returned when a platform requires user login or re-verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthChallenge {
    pub platform_id: String,
    pub status: CredentialStatus,
    pub reason: String,
    pub login_spec: Option<AuthLoginSpec>,
}

/// OS-backed secret storage boundary (Keychain / DPAPI / Android Keystore / Secret Service).
pub trait CredentialVault: Send + Sync {
    fn get_secret(&self, account_key: &str) -> PrismResult<Option<String>>;
    fn set_secret(&self, account_key: &str, secret: &str) -> PrismResult<()>;
    fn delete_secret(&self, account_key: &str) -> PrismResult<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_preset_prioritizes_hifi_and_clean_stage() {
        let preset = ScenePreset::for_domain(
            &ContentDomain::MusicPerformance,
            AspectProfile::Portrait9x16,
        );
        assert_eq!(preset.audio, AudioProfile::HiFiMusic);
        assert_eq!(preset.danmaku, DanmakuMode::DrawerOnly);
        assert!(preset.allow_audio_only_background);
        assert!(preset.hide_gift_banners);
    }

    #[test]
    fn travel_and_custom_domains_keep_portrait_and_subtle_danmaku() {
        let travel =
            ScenePreset::for_domain(&ContentDomain::TravelOutdoor, AspectProfile::Portrait9x16);
        assert_eq!(travel.aspect, AspectProfile::Portrait9x16);
        assert_eq!(travel.danmaku, DanmakuMode::Subtle);

        let custom = ScenePreset::for_domain(
            &ContentDomain::Custom("architecture_walk".to_string()),
            AspectProfile::Auto,
        );
        assert_eq!(custom.aspect, AspectProfile::Auto);
        assert!(custom.hide_gift_banners);
    }

    #[test]
    fn gaming_preset_enables_low_latency_and_full_danmaku() {
        let gaming =
            ScenePreset::for_domain(&ContentDomain::GamingEsports, AspectProfile::Landscape16x9);
        assert!(gaming.prefer_low_latency);
        assert_eq!(gaming.danmaku, DanmakuMode::FullFlying);
    }

    #[test]
    fn content_filter_policy_handles_nsfw_opt_in_and_tv_lock() {
        let default_policy = ContentFilterPolicy::default();
        assert!(default_policy.allows(ContentRating::General, false));
        assert!(!default_policy.allows(ContentRating::Nsfw, false));

        let opted_in = ContentFilterPolicy {
            allow_nsfw: true,
            ..ContentFilterPolicy::default()
        };
        assert!(opted_in.allows(ContentRating::Nsfw, false));
        // TV safe lock protects living-room viewing even when opted in on personal screens.
        assert!(!opted_in.allows(ContentRating::Nsfw, true));

        let tv_unlocked = ContentFilterPolicy {
            allow_nsfw: true,
            tv_safe_lock: false,
            ..ContentFilterPolicy::default()
        };
        assert!(tv_unlocked.allows(ContentRating::Nsfw, true));
    }

    #[test]
    fn app_error_maps_prism_error_and_serializes_tagged_json() {
        let auth: AppError = PrismError::NeedsLogin("cookie expired".to_string()).into();
        assert!(auth.requires_auth());
        assert!(!auth.is_retryable());
        let json = serde_json::to_string(&auth).unwrap();
        assert!(json.contains("\"code\":\"auth_required\""));

        let net: AppError = PrismError::Network("timeout".to_string()).into();
        assert!(net.is_retryable());

        let ack = MutationAck {
            id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_string(),
            ok: true,
            updated_at_ms: 1_700_000_000_000,
        };
        assert!(serde_json::to_string(&ack).unwrap().contains("\"ok\":true"));

        let cancelled = AppError::Cancelled("user switched card".to_string());
        assert!(cancelled.is_cancelled());
        assert!(!cancelled.is_retryable());
        let c_json = serde_json::to_string(&cancelled).unwrap();
        assert!(c_json.contains("\"code\":\"cancelled\""));

        let ev = AppEvent::RelayFailover {
            session_id: "s1".to_string(),
            from_line_id: "primary".to_string(),
            to_line_id: "backup_1".to_string(),
            reason: "stall timeout".to_string(),
        };
        let ev_json = serde_json::to_string(&ev).unwrap();
        assert!(ev_json.contains("\"kind\":\"relay_failover\""));
    }
}
