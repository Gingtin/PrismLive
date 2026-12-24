use std::sync::Arc;

use prism_core_types::{PrismError, PrismResult};
use serde::{Deserialize, Serialize};

use crate::sites::{
    AcfunSite, BaiduLiveSite, BigoSite, BilibiliSite, CcSite, ChzzkSite, DouyinSite, DouyuSite,
    Fc2LiveSite, HuyaSite, InkeSite, JdLiveSite, KickSite, KilakilaSite, KuaishouSite,
    KugouLiveSite, LiveMeSite, LookLiveSite, MissevanSite, NiconicoSite, PandaLiveSite,
    PicartoSite, SeventeenLiveSite, ShowroomSite, SixRoomSite, SoopSite, SteamBroadcastSite,
    TikTokSite, TwitcastingSite, TwitchSite, WeiboSite, XiaohongshuSite, YouTubeSite, YySite,
};
use crate::LiveSite;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedTarget {
    pub platform_id: String,
    pub display_name: String,
    pub room_id: String,
}

/// Registry for Tier-1 native live platforms with unified URL / `platform:room_id` routing.
pub struct SiteRegistry {
    sites: Vec<Arc<dyn LiveSite>>,
}

impl Default for SiteRegistry {
    fn default() -> Self {
        Self::with_builtin_tier1()
    }
}

impl SiteRegistry {
    pub fn with_builtin_tier1() -> Self {
        Self::with_builtin_all()
    }

    pub fn with_builtin_all() -> Self {
        Self {
            sites: vec![
                Arc::new(BilibiliSite),
                Arc::new(DouyuSite),
                Arc::new(DouyinSite),
                Arc::new(HuyaSite),
                Arc::new(TwitchSite),
                Arc::new(YouTubeSite),
                Arc::new(Fc2LiveSite),
                Arc::new(PicartoSite),
                Arc::new(ChzzkSite),
                Arc::new(PandaLiveSite),
                Arc::new(SoopSite),
                Arc::new(KuaishouSite),
                Arc::new(YySite),
                Arc::new(CcSite),
                Arc::new(AcfunSite),
                Arc::new(MissevanSite),
                Arc::new(InkeSite),
                Arc::new(KilakilaSite),
                Arc::new(XiaohongshuSite),
                Arc::new(WeiboSite),
                Arc::new(JdLiveSite),
                Arc::new(KugouLiveSite),
                Arc::new(BaiduLiveSite),
                Arc::new(SixRoomSite),
                Arc::new(LookLiveSite),
                Arc::new(KickSite),
                Arc::new(NiconicoSite),
                Arc::new(TwitcastingSite),
                Arc::new(ShowroomSite),
                Arc::new(SeventeenLiveSite),
                Arc::new(BigoSite),
                Arc::new(SteamBroadcastSite),
                Arc::new(LiveMeSite),
                Arc::new(TikTokSite),
            ],
        }
    }

    pub fn list_platforms(&self) -> Vec<(&'static str, &'static str)> {
        self.sites
            .iter()
            .map(|s| (s.platform_id(), s.display_name()))
            .collect()
    }

    /// Resolves either `platform:room_id` or a full URL / share text across registered sites.
    pub fn resolve_input(&self, raw: &str) -> PrismResult<ResolvedTarget> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(PrismError::InvalidArgument("empty room input".to_string()));
        }

        // Support explicit `platform:room_id` shorthand (e.g. `bilibili:21452505`)
        if !trimmed.contains("://") {
            if let Some((prefix, rest)) = trimmed.split_once(':') {
                let target_pid = prefix.trim().to_ascii_lowercase();
                if let Some(site) = self.sites.iter().find(|s| s.platform_id() == target_pid) {
                    let room_id = site.parse_room_id(rest.trim())?;
                    return Ok(ResolvedTarget {
                        platform_id: site.platform_id().to_string(),
                        display_name: site.display_name().to_string(),
                        room_id,
                    });
                }
            }
        }

        for site in &self.sites {
            if let Some(room_id) = site.try_parse_url(trimmed) {
                return Ok(ResolvedTarget {
                    platform_id: site.platform_id().to_string(),
                    display_name: site.display_name().to_string(),
                    room_id,
                });
            }
        }

        Err(PrismError::Parse {
            platform: "registry".to_string(),
            message: format!("unrecognized live URL or shorthand: `{trimmed}`"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_urls_and_shorthand_across_all_six_tier1_sites() {
        let reg = SiteRegistry::with_builtin_tier1();
        assert_eq!(reg.list_platforms().len(), 34);

        let bili = reg
            .resolve_input("https://live.bilibili.com/21452505?spm_id_from=333")
            .unwrap();
        assert_eq!(bili.platform_id, "bilibili");
        assert_eq!(bili.room_id, "21452505");

        let douyu = reg
            .resolve_input("https://www.douyu.com/topic/abc?rid=9999")
            .unwrap();
        assert_eq!(douyu.platform_id, "douyu");
        assert_eq!(douyu.room_id, "9999");

        let douyin = reg
            .resolve_input("来看户外旅行直播 https://live.douyin.com/80017709309 点击进入")
            .unwrap();
        assert_eq!(douyin.platform_id, "douyin");
        assert_eq!(douyin.room_id, "80017709309");

        let huya = reg.resolve_input("https://www.huya.com/660000").unwrap();
        assert_eq!(huya.platform_id, "huya");
        assert_eq!(huya.room_id, "660000");

        let twitch = reg.resolve_input("https://www.twitch.tv/TokyoDJ").unwrap();
        assert_eq!(twitch.platform_id, "twitch");
        assert_eq!(twitch.room_id, "tokyodj");

        let yt_handle = reg
            .resolve_input("https://www.youtube.com/@LofiGirl/live")
            .unwrap();
        assert_eq!(yt_handle.platform_id, "youtube");
        assert_eq!(yt_handle.room_id, "@LofiGirl");

        let yt_watch = reg
            .resolve_input("https://www.youtube.com/watch?v=jfKfPfyJRdk")
            .unwrap();
        assert_eq!(yt_watch.platform_id, "youtube");
        assert_eq!(yt_watch.room_id, "jfKfPfyJRdk");

        let short = reg.resolve_input("bilibili:7777").unwrap();
        assert_eq!(short.platform_id, "bilibili");
        assert_eq!(short.room_id, "7777");
    }

    #[test]
    fn handles_uppercase_urls_cjk_punctuation_and_malformed_json_across_all_sites() {
        let reg = SiteRegistry::with_builtin_tier1();

        // Uppercase schemes & trailing CJK share-text punctuation
        let bili = reg
            .resolve_input("快来看：HTTPS://LIVE.BILIBILI.COM/21452505，超级好看！")
            .unwrap();
        assert_eq!(bili.platform_id, "bilibili");
        assert_eq!(bili.room_id, "21452505");

        let twitch = reg
            .resolve_input("推荐现场（Https://www.twitch.tv/TokyoDJ。）")
            .unwrap();
        assert_eq!(twitch.platform_id, "twitch");
        assert_eq!(twitch.room_id, "tokyodj");

        let yt = reg
            .resolve_input("慢直播：HTTPS://www.youtube.com/watch?v=jfKfPfyJRdk）")
            .unwrap();
        assert_eq!(yt.platform_id, "youtube");
        assert_eq!(yt.room_id, "jfKfPfyJRdk");

        // Malformed / partial / unexpected-type JSON must return Err cleanly (zero panic)
        for bad_json in [
            "",
            "not json",
            "null",
            "[]",
            "{}",
            r#"{"data": "wrong_type"}"#,
        ] {
            assert!(BilibiliSite::parse_room_info_json(bad_json).is_err());
            assert!(DouyuSite::parse_betard_json(bad_json).is_err());
            assert!(DouyinSite::parse_room_json(bad_json).is_err());
            assert!(HuyaSite::parse_room_json(bad_json).is_err());
            assert!(TwitchSite::parse_room_json(bad_json).is_err());
            assert!(YouTubeSite::parse_room_json(bad_json).is_err());
        }
    }
}
