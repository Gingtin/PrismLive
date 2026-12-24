//! Platform adapter registry, multi-genre classifier, and Tier-1 native sites.

pub mod auth;
pub mod client;
pub mod crypto;
pub mod hls;
pub mod registry;
pub mod sites;

use prism_core_types::{ContentDomain, PrismResult, RoomSnapshot};

pub use auth::{auth_login_spec, cookie_domains_for_platform};
pub use client::LiveCoreClient;
pub use registry::{ResolvedTarget, SiteRegistry};

/// Unified trait implemented by every Tier-1 native platform and plugin bridge.
pub trait LiveSite: Send + Sync {
    fn platform_id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    /// Extracts a normalized room ID from a URL, share text, or raw room ID if owned by this site.
    fn try_parse_url(&self, input: &str) -> Option<String>;
    fn parse_room_id(&self, input: &str) -> PrismResult<String>;
    fn normalize_snapshot(&self, snapshot: RoomSnapshot) -> RoomSnapshot {
        snapshot
    }
}

/// Rule-based normalizer that maps raw platform category strings & tags into `ContentDomain`.
/// User manual assignment to a custom Space always overrides this auto-classification.
pub struct DomainClassifier;

impl DomainClassifier {
    pub fn classify(raw_category: &str, tags: &[String]) -> ContentDomain {
        let mut combined = raw_category.to_lowercase();
        for tag in tags {
            combined.push(' ');
            combined.push_str(&tag.to_lowercase());
        }

        let contains_any = |keys: &[&str]| keys.iter().any(|k| combined.contains(k));

        if contains_any(&[
            "旅行", "户外", "旅游", "徒步", "航拍", "irl", "travel", "outdoor",
        ]) {
            ContentDomain::TravelOutdoor
        } else if contains_any(&["慢直播", "风景", "街景", "webcam", "slow live", "scenery"])
        {
            ContentDomain::SlowLive
        } else if contains_any(&[
            "音乐",
            "唱歌",
            "唱见",
            "演唱会",
            "电台",
            "music",
            "singing",
            "concert",
        ]) {
            ContentDomain::MusicPerformance
        } else if contains_any(&["舞蹈", "宅舞", "街舞", "舞台", "dance", "stage"]) {
            ContentDomain::DanceStage
        } else if contains_any(&["电视", "卫视", "新闻", "iptv", "cctv", "news", "tv"]) {
            ContentDomain::LiveTv
        } else if contains_any(&[
            "知识",
            "科技",
            "访谈",
            "播客",
            "聊天",
            "podcast",
            "talk",
            "just chatting",
        ]) {
            ContentDomain::TalkPodcast
        } else if contains_any(&[
            "游戏", "电竞", "网游", "单机", "手游", "game", "esports", "lol", "dota", "cs2",
            "valorant",
        ]) {
            ContentDomain::GamingEsports
        } else {
            let trimmed = raw_category.trim();
            if trimmed.is_empty() {
                ContentDomain::Custom("general".to_string())
            } else {
                ContentDomain::Custom(trimmed.to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_diverse_genres_accurately() {
        assert_eq!(
            DomainClassifier::classify("户外旅行", &[]),
            ContentDomain::TravelOutdoor
        );
        assert_eq!(
            DomainClassifier::classify("唱见电台", &[]),
            ContentDomain::MusicPerformance
        );
        assert_eq!(
            DomainClassifier::classify("舞蹈区", &[]),
            ContentDomain::DanceStage
        );
        assert_eq!(
            DomainClassifier::classify("英雄联盟", &["电竞".to_string()]),
            ContentDomain::GamingEsports
        );
        assert_eq!(
            DomainClassifier::classify("手工陶艺", &[]),
            ContentDomain::Custom("手工陶艺".to_string())
        );
    }
}
