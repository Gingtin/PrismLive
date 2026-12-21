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

/// User-configurable content visibility policy (NSFW off by default).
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
    /// Optional flag so a private/NSFW Space is hidden unless NSFW policy is enabled.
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
}
