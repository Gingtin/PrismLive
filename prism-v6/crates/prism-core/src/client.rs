//! Unified async live client dispatching across all registered native platform adapters.

use std::sync::Arc;

use prism_core_types::{
    DanmakuEndpoint, LiveRoomPage, PlayResolution, PrismError, PrismResult, RoomSnapshot,
};
use prism_net::tls_client::{ProxyConfig, StealthTlsClient};

use crate::sites::acfun::AcfunAdapter;
use crate::sites::baidulive::BaiduLiveAdapter;
use crate::sites::bigo::BigoAdapter;
use crate::sites::bilibili::BilibiliAdapter;
use crate::sites::cc::CcAdapter;
use crate::sites::chzzk::ChzzkAdapter;
use crate::sites::douyin::DouyinAdapter;
use crate::sites::douyu::DouyuAdapter;
use crate::sites::fc2live::{Fc2ControlHandle, Fc2LiveAdapter};
use crate::sites::huya::HuyaAdapter;
use crate::sites::inke::InkeAdapter;
use crate::sites::jdlive::JdLiveAdapter;
use crate::sites::kick::KickAdapter;
use crate::sites::kilakila::KilakilaAdapter;
use crate::sites::kuaishou::KuaishouAdapter;
use crate::sites::kugoulive::KugouLiveAdapter;
use crate::sites::liveme::LiveMeAdapter;
use crate::sites::looklive::LookLiveAdapter;
use crate::sites::missevan::MissevanAdapter;
use crate::sites::niconico::{NiconicoAdapter, NiconicoSeatHandle};
use crate::sites::pandalive::PandaLiveAdapter;
use crate::sites::picarto::PicartoAdapter;
use crate::sites::seventeenlive::SeventeenLiveAdapter;
use crate::sites::showroom::ShowroomAdapter;
use crate::sites::sixroom::SixRoomAdapter;
use crate::sites::soop::SoopAdapter;
use crate::sites::steambroadcast::SteamBroadcastAdapter;
use crate::sites::tiktok::TikTokAdapter;
use crate::sites::twitcasting::TwitcastingAdapter;
use crate::sites::twitch::TwitchAdapter;
use crate::sites::weibo::WeiboAdapter;
use crate::sites::xiaohongshu::XiaohongshuAdapter;
use crate::sites::youtube::YouTubeAdapter;
use crate::sites::yy::YyAdapter;

/// Unified HTTP/API facade for all registered native platforms.
pub struct LiveCoreClient {
    pub http: Arc<StealthTlsClient>,
    pub bilibili: BilibiliAdapter,
    pub douyu: DouyuAdapter,
    pub huya: HuyaAdapter,
    pub douyin: DouyinAdapter,
    pub twitch: TwitchAdapter,
    pub youtube: YouTubeAdapter,
    pub fc2live: Fc2LiveAdapter,
    pub picarto: PicartoAdapter,
    pub chzzk: ChzzkAdapter,
    pub pandalive: PandaLiveAdapter,
    pub soop: SoopAdapter,
    pub kuaishou: KuaishouAdapter,
    pub yy: YyAdapter,
    pub cc: CcAdapter,
    pub acfun: AcfunAdapter,
    pub missevan: MissevanAdapter,
    pub inke: InkeAdapter,
    pub kilakila: KilakilaAdapter,
    pub xiaohongshu: XiaohongshuAdapter,
    pub weibo: WeiboAdapter,
    pub jdlive: JdLiveAdapter,
    pub kugoulive: KugouLiveAdapter,
    pub baidulive: BaiduLiveAdapter,
    pub sixroom: SixRoomAdapter,
    pub looklive: LookLiveAdapter,
    pub kick: KickAdapter,
    pub niconico: NiconicoAdapter,
    pub twitcasting: TwitcastingAdapter,
    pub showroom: ShowroomAdapter,
    pub seventeenlive: SeventeenLiveAdapter,
    pub bigo: BigoAdapter,
    pub steambroadcast: SteamBroadcastAdapter,
    pub liveme: LiveMeAdapter,
    pub tiktok: TikTokAdapter,
}

impl LiveCoreClient {
    pub fn new(proxy_config: ProxyConfig) -> PrismResult<Self> {
        let http = Arc::new(StealthTlsClient::new(proxy_config)?);
        Ok(Self::with_client(http))
    }

    pub fn with_client(http: Arc<StealthTlsClient>) -> Self {
        Self {
            bilibili: BilibiliAdapter::new(Arc::clone(&http)),
            douyu: DouyuAdapter::new(Arc::clone(&http)),
            huya: HuyaAdapter::new(Arc::clone(&http)),
            douyin: DouyinAdapter::new(Arc::clone(&http)),
            twitch: TwitchAdapter::new(Arc::clone(&http)),
            youtube: YouTubeAdapter::new(Arc::clone(&http)),
            fc2live: Fc2LiveAdapter::new(Arc::clone(&http)),
            picarto: PicartoAdapter::new(Arc::clone(&http)),
            chzzk: ChzzkAdapter::new(Arc::clone(&http)),
            pandalive: PandaLiveAdapter::new(Arc::clone(&http)),
            soop: SoopAdapter::new(Arc::clone(&http)),
            kuaishou: KuaishouAdapter::new(Arc::clone(&http)),
            yy: YyAdapter::new(Arc::clone(&http)),
            cc: CcAdapter::new(Arc::clone(&http)),
            acfun: AcfunAdapter::new(Arc::clone(&http)),
            missevan: MissevanAdapter::new(Arc::clone(&http)),
            inke: InkeAdapter::new(Arc::clone(&http)),
            kilakila: KilakilaAdapter::new(Arc::clone(&http)),
            xiaohongshu: XiaohongshuAdapter::new(Arc::clone(&http)),
            weibo: WeiboAdapter::new(Arc::clone(&http)),
            jdlive: JdLiveAdapter::new(Arc::clone(&http)),
            kugoulive: KugouLiveAdapter::new(Arc::clone(&http)),
            baidulive: BaiduLiveAdapter::new(Arc::clone(&http)),
            sixroom: SixRoomAdapter::new(Arc::clone(&http)),
            looklive: LookLiveAdapter::new(Arc::clone(&http)),
            kick: KickAdapter::new(Arc::clone(&http)),
            niconico: NiconicoAdapter::new(Arc::clone(&http)),
            twitcasting: TwitcastingAdapter::new(Arc::clone(&http)),
            showroom: ShowroomAdapter::new(Arc::clone(&http)),
            seventeenlive: SeventeenLiveAdapter::new(Arc::clone(&http)),
            bigo: BigoAdapter::new(Arc::clone(&http)),
            steambroadcast: SteamBroadcastAdapter::new(Arc::clone(&http)),
            liveme: LiveMeAdapter::new(Arc::clone(&http)),
            tiktok: TikTokAdapter::new(Arc::clone(&http)),
            http,
        }
    }

    pub async fn open_niconico_seat(
        &self,
        room_id: &str,
        cookie: Option<&str>,
        want_message_server: bool,
    ) -> PrismResult<NiconicoSeatHandle> {
        self.niconico
            .open_seat_handle(room_id, cookie, want_message_server)
            .await
    }

    pub async fn open_fc2_control(
        &self,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<Fc2ControlHandle> {
        self.fc2live.open_control_handle(room_id, cookie).await
    }

    pub async fn fetch_room_detail(
        &self,
        platform: &str,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        match platform.trim().to_ascii_lowercase().as_str() {
            "bilibili" => self.bilibili.fetch_room_detail(room_id, cookie).await,
            "douyu" => self.douyu.fetch_room_detail(room_id, cookie).await,
            "huya" => self.huya.fetch_room_detail(room_id, cookie).await,
            "douyin" => self.douyin.fetch_room_detail(room_id, cookie).await,
            "twitch" => self.twitch.fetch_room_detail(room_id, cookie).await,
            "youtube" => self.youtube.fetch_room_detail(room_id, cookie).await,
            "fc2live" => self.fc2live.fetch_room_detail(room_id, cookie).await,
            "picarto" => self.picarto.fetch_room_detail(room_id, cookie).await,
            "chzzk" => self.chzzk.fetch_room_detail(room_id, cookie).await,
            "pandalive" => self.pandalive.fetch_room_detail(room_id, cookie).await,
            "soop" => self.soop.fetch_room_detail(room_id, cookie).await,
            "kuaishou" => self.kuaishou.fetch_room_detail(room_id, cookie).await,
            "yy" => self.yy.fetch_room_detail(room_id, cookie).await,
            "cc" => self.cc.fetch_room_detail(room_id, cookie).await,
            "acfun" => self.acfun.fetch_room_detail(room_id, cookie).await,
            "missevan" => self.missevan.fetch_room_detail(room_id, cookie).await,
            "inke" => self.inke.fetch_room_detail(room_id, cookie).await,
            "kilakila" => self.kilakila.fetch_room_detail(room_id, cookie).await,
            "xiaohongshu" => self.xiaohongshu.fetch_room_detail(room_id, cookie).await,
            "weibo" => self.weibo.fetch_room_detail(room_id, cookie).await,
            "jdlive" => self.jdlive.fetch_room_detail(room_id, cookie).await,
            "kugoulive" => self.kugoulive.fetch_room_detail(room_id, cookie).await,
            "baidulive" => self.baidulive.fetch_room_detail(room_id, cookie).await,
            "sixroom" => self.sixroom.fetch_room_detail(room_id, cookie).await,
            "looklive" => self.looklive.fetch_room_detail(room_id, cookie).await,
            "kick" => self.kick.fetch_room_detail(room_id, cookie).await,
            "niconico" => self.niconico.fetch_room_detail(room_id, cookie).await,
            "twitcasting" => self.twitcasting.fetch_room_detail(room_id, cookie).await,
            "showroom" => self.showroom.fetch_room_detail(room_id, cookie).await,
            "seventeenlive" => self.seventeenlive.fetch_room_detail(room_id, cookie).await,
            "bigo" => self.bigo.fetch_room_detail(room_id, cookie).await,
            "steambroadcast" => self.steambroadcast.fetch_room_detail(room_id, cookie).await,
            "liveme" => self.liveme.fetch_room_detail(room_id, cookie).await,
            "tiktok" => self.tiktok.fetch_room_detail(room_id, cookie).await,
            other => Err(PrismError::InvalidArgument(format!(
                "unsupported platform `{other}`"
            ))),
        }
    }

    pub async fn fetch_play_resolution(
        &self,
        platform: &str,
        room_id: &str,
        quality_id: Option<&str>,
        cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        match platform.trim().to_ascii_lowercase().as_str() {
            "bilibili" => {
                self.bilibili
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "douyu" => {
                self.douyu
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "huya" => {
                self.huya
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "douyin" => {
                self.douyin
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "twitch" => {
                self.twitch
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "youtube" => {
                self.youtube
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "fc2live" => {
                self.fc2live
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "picarto" => {
                self.picarto
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "chzzk" => {
                self.chzzk
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "pandalive" => {
                self.pandalive
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "soop" => {
                self.soop
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "kuaishou" => {
                self.kuaishou
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "yy" => {
                self.yy
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "cc" => {
                self.cc
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "acfun" => {
                self.acfun
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "missevan" => {
                self.missevan
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "inke" => {
                self.inke
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "kilakila" => {
                self.kilakila
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "xiaohongshu" => {
                self.xiaohongshu
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "weibo" => {
                self.weibo
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "jdlive" => {
                self.jdlive
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "kugoulive" => {
                self.kugoulive
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "baidulive" => {
                self.baidulive
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "sixroom" => {
                self.sixroom
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "looklive" => {
                self.looklive
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "kick" => {
                self.kick
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "niconico" => {
                self.niconico
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "twitcasting" => {
                self.twitcasting
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "showroom" => {
                self.showroom
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "seventeenlive" => {
                self.seventeenlive
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "bigo" => {
                self.bigo
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "steambroadcast" => {
                self.steambroadcast
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "liveme" => {
                self.liveme
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            "tiktok" => {
                self.tiktok
                    .fetch_play_resolution(room_id, quality_id, cookie)
                    .await
            }
            other => Err(PrismError::InvalidArgument(format!(
                "unsupported platform `{other}`"
            ))),
        }
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        platform: &str,
        room_id: &str,
        cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        match platform.trim().to_ascii_lowercase().as_str() {
            "bilibili" => self.bilibili.fetch_danmaku_endpoint(room_id, cookie).await,
            "douyu" => self.douyu.fetch_danmaku_endpoint(room_id, cookie).await,
            "huya" => self.huya.fetch_danmaku_endpoint(room_id, cookie).await,
            "douyin" => self.douyin.fetch_danmaku_endpoint(room_id, cookie).await,
            "twitch" => self.twitch.fetch_danmaku_endpoint(room_id, cookie).await,
            "youtube" => self.youtube.fetch_danmaku_endpoint(room_id, cookie).await,
            "fc2live" => self.fc2live.fetch_danmaku_endpoint(room_id, cookie).await,
            "picarto" => self.picarto.fetch_danmaku_endpoint(room_id, cookie).await,
            "chzzk" => self.chzzk.fetch_danmaku_endpoint(room_id, cookie).await,
            "pandalive" => self.pandalive.fetch_danmaku_endpoint(room_id, cookie).await,
            "soop" => self.soop.fetch_danmaku_endpoint(room_id, cookie).await,
            "kuaishou" => self.kuaishou.fetch_danmaku_endpoint(room_id, cookie).await,
            "yy" => self.yy.fetch_danmaku_endpoint(room_id, cookie).await,
            "cc" => self.cc.fetch_danmaku_endpoint(room_id, cookie).await,
            "acfun" => self.acfun.fetch_danmaku_endpoint(room_id, cookie).await,
            "missevan" => self.missevan.fetch_danmaku_endpoint(room_id, cookie).await,
            "inke" => self.inke.fetch_danmaku_endpoint(room_id, cookie).await,
            "kilakila" => self.kilakila.fetch_danmaku_endpoint(room_id, cookie).await,
            "xiaohongshu" => {
                self.xiaohongshu
                    .fetch_danmaku_endpoint(room_id, cookie)
                    .await
            }
            "weibo" => self.weibo.fetch_danmaku_endpoint(room_id, cookie).await,
            "jdlive" => self.jdlive.fetch_danmaku_endpoint(room_id, cookie).await,
            "kugoulive" => self.kugoulive.fetch_danmaku_endpoint(room_id, cookie).await,
            "baidulive" => self.baidulive.fetch_danmaku_endpoint(room_id, cookie).await,
            "sixroom" => self.sixroom.fetch_danmaku_endpoint(room_id, cookie).await,
            "looklive" => self.looklive.fetch_danmaku_endpoint(room_id, cookie).await,
            "kick" => self.kick.fetch_danmaku_endpoint(room_id, cookie).await,
            "niconico" => self.niconico.fetch_danmaku_endpoint(room_id, cookie).await,
            "twitcasting" => {
                self.twitcasting
                    .fetch_danmaku_endpoint(room_id, cookie)
                    .await
            }
            "showroom" => self.showroom.fetch_danmaku_endpoint(room_id, cookie).await,
            "seventeenlive" => {
                self.seventeenlive
                    .fetch_danmaku_endpoint(room_id, cookie)
                    .await
            }
            "bigo" => self.bigo.fetch_danmaku_endpoint(room_id, cookie).await,
            "steambroadcast" => {
                self.steambroadcast
                    .fetch_danmaku_endpoint(room_id, cookie)
                    .await
            }
            "liveme" => self.liveme.fetch_danmaku_endpoint(room_id, cookie).await,
            "tiktok" => self.tiktok.fetch_danmaku_endpoint(room_id, cookie).await,
            other => Err(PrismError::InvalidArgument(format!(
                "danmaku endpoint not supported for `{other}`"
            ))),
        }
    }

    pub async fn fetch_popular(
        &self,
        platform: &str,
        page: u32,
        page_size: u32,
    ) -> PrismResult<LiveRoomPage> {
        self.fetch_popular_with_policy(platform, page, page_size, false)
            .await
    }

    pub async fn fetch_popular_with_policy(
        &self,
        platform: &str,
        page: u32,
        page_size: u32,
        include_nsfw: bool,
    ) -> PrismResult<LiveRoomPage> {
        let single_page = |fut_res: PrismResult<LiveRoomPage>| -> PrismResult<LiveRoomPage> {
            let mut out = fut_res?;
            out.has_more = false;
            Ok(out)
        };
        let empty_page = || {
            Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            })
        };
        match platform.trim().to_ascii_lowercase().as_str() {
            "bilibili" => self.bilibili.fetch_popular(page, page_size).await,
            "douyu" => self.douyu.fetch_popular(page).await,
            "huya" => self.huya.fetch_popular(page).await,
            "douyin" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.douyin.fetch_popular().await)
                }
            }
            "twitch" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.twitch.fetch_popular(page_size).await)
                }
            }
            "youtube" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.youtube.fetch_popular().await)
                }
            }
            "fc2live" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.fc2live.fetch_popular(include_nsfw).await)
                }
            }
            "picarto" => self.picarto.fetch_popular(page, include_nsfw).await,
            "chzzk" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.chzzk.fetch_popular(include_nsfw).await)
                }
            }
            "pandalive" => self.pandalive.fetch_popular(page, include_nsfw).await,
            "soop" => self.soop.fetch_popular(page, include_nsfw).await,
            "kuaishou" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.kuaishou.fetch_popular().await)
                }
            }
            "yy" => self.yy.fetch_popular(page, page_size).await,
            "cc" => self.cc.fetch_popular(page, page_size).await,
            "acfun" => self.acfun.fetch_popular(page, page_size).await,
            "missevan" => self.missevan.fetch_popular(page).await,
            "inke" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.inke.fetch_popular().await)
                }
            }
            "kilakila" => self.kilakila.fetch_popular(page, page_size).await,
            "xiaohongshu" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.xiaohongshu.fetch_popular().await)
                }
            }
            "weibo" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.weibo.fetch_popular().await)
                }
            }
            "jdlive" => self.jdlive.fetch_popular(page).await,
            "kugoulive" => self.kugoulive.fetch_popular(page).await,
            "baidulive" => self.baidulive.fetch_popular(page).await,
            "sixroom" => self.sixroom.fetch_popular(page, page_size).await,
            "looklive" => self.looklive.fetch_popular(page).await,
            "kick" => self.kick.fetch_popular(page).await,
            "niconico" => self.niconico.fetch_popular(page).await,
            "twitcasting" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.twitcasting.fetch_popular().await)
                }
            }
            "showroom" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.showroom.fetch_popular().await)
                }
            }
            "seventeenlive" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.seventeenlive.fetch_popular().await)
                }
            }
            "bigo" => self.bigo.fetch_popular(page).await,
            "steambroadcast" => self.steambroadcast.fetch_popular(page).await,
            "liveme" => self.liveme.fetch_popular(page, page_size).await,
            "tiktok" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.tiktok.fetch_popular().await)
                }
            }
            other => Err(PrismError::InvalidArgument(format!(
                "popular feed not supported for `{other}`"
            ))),
        }
    }

    pub async fn search_rooms(
        &self,
        platform: &str,
        keyword: &str,
        page: u32,
    ) -> PrismResult<LiveRoomPage> {
        self.search_rooms_with_context(platform, keyword, page, false, None)
            .await
    }

    pub async fn search_rooms_with_policy(
        &self,
        platform: &str,
        keyword: &str,
        page: u32,
        include_nsfw: bool,
    ) -> PrismResult<LiveRoomPage> {
        self.search_rooms_with_context(platform, keyword, page, include_nsfw, None)
            .await
    }

    pub async fn search_rooms_with_context(
        &self,
        platform: &str,
        keyword: &str,
        page: u32,
        include_nsfw: bool,
        cookie: Option<&str>,
    ) -> PrismResult<LiveRoomPage> {
        let single_page = |fut_res: PrismResult<LiveRoomPage>| -> PrismResult<LiveRoomPage> {
            let mut out = fut_res?;
            out.has_more = false;
            Ok(out)
        };
        let empty_page = || {
            Ok(LiveRoomPage {
                rooms: vec![],
                has_more: false,
            })
        };
        match platform.trim().to_ascii_lowercase().as_str() {
            "bilibili" => {
                self.bilibili
                    .search_rooms_with_cookie(keyword, page, cookie)
                    .await
            }
            "douyu" => self.douyu.search_rooms(keyword, page).await,
            "huya" => self.huya.search_rooms(keyword, page).await,
            "douyin" => {
                self.douyin
                    .search_rooms_with_cookie(keyword, page, cookie)
                    .await
            }
            "twitch" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.twitch.search_rooms(keyword, page).await)
                }
            }
            "youtube" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.youtube.search_rooms(keyword).await)
                }
            }
            "fc2live" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.fc2live.search_rooms(keyword, include_nsfw).await)
                }
            }
            "picarto" => self.picarto.search_rooms(keyword, page).await,
            "chzzk" => self.chzzk.search_rooms(keyword, page).await,
            "pandalive" => {
                self.pandalive
                    .search_rooms(keyword, page, include_nsfw)
                    .await
            }
            "soop" => self.soop.search_rooms(keyword, page, include_nsfw).await,
            "kuaishou" => self.kuaishou.search_rooms(keyword, page).await,
            "yy" => self.yy.search_rooms(keyword, page).await,
            "cc" => self.cc.search_rooms(keyword, page, 20).await,
            "acfun" => self.acfun.search_rooms(keyword, page).await,
            "missevan" => self.missevan.search_rooms(keyword, page).await,
            "inke" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.inke.search_rooms(keyword).await)
                }
            }
            "kilakila" => self.kilakila.search_rooms(keyword, page).await,
            "xiaohongshu" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.xiaohongshu.search_rooms(keyword).await)
                }
            }
            "weibo" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.weibo.search_rooms(keyword).await)
                }
            }
            "jdlive" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.jdlive.search_rooms(keyword).await)
                }
            }
            "kugoulive" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.kugoulive.search_rooms(keyword).await)
                }
            }
            "baidulive" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.baidulive.search_rooms(keyword).await)
                }
            }
            "sixroom" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.sixroom.search_rooms(keyword).await)
                }
            }
            "looklive" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.looklive.search_rooms(keyword).await)
                }
            }
            "kick" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.kick.search_rooms(keyword).await)
                }
            }
            "niconico" => self.niconico.search_rooms(keyword, page).await,
            "twitcasting" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.twitcasting.search_rooms(keyword).await)
                }
            }
            "showroom" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.showroom.search_rooms(keyword).await)
                }
            }
            "seventeenlive" => {
                if page > 1 {
                    empty_page()
                } else {
                    single_page(self.seventeenlive.search_rooms(keyword).await)
                }
            }
            "bigo" => self.bigo.search_rooms(keyword, page).await,
            "steambroadcast" => self.steambroadcast.search_rooms(keyword, page).await,
            "liveme" => self.liveme.search_rooms(keyword, page).await,
            "tiktok" => self.tiktok.search_rooms(keyword, page).await,
            other => Err(PrismError::InvalidArgument(format!(
                "search not supported for `{other}`"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core_types::StreamFormat;
    use prism_net::ssrf::OutboundPolicy;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_http<F>(
        max_requests: usize,
        handler: F,
    ) -> (String, tokio::task::JoinHandle<()>)
    where
        F: Fn(&str) -> (u16, Vec<(&'static str, String)>, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let base = format!("http://127.0.0.1:{port}");
        let join = tokio::spawn(async move {
            for _ in 0..max_requests {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let (status, headers, body) = handler(first_line);
                let mut resp = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                for (k, v) in headers {
                    resp.push_str(&format!("{k}: {v}\r\n"));
                }
                resp.push_str("\r\n");
                resp.push_str(&body);
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });
        (base, join)
    }

    fn loopback_http() -> Arc<StealthTlsClient> {
        Arc::new(
            StealthTlsClient::new(ProxyConfig {
                outbound_policy: OutboundPolicy::AllowLoopback,
                ..ProxyConfig::default()
            })
            .unwrap(),
        )
    }

    #[tokio::test]
    async fn bilibili_adapter_mock_roundtrip_handles_wbi_and_play_info() {
        let (base, srv) = spawn_mock_http(4, |line| {
            if line.contains("/x/frontend/finger/spi") {
                (200, vec![], r#"{"code":0,"data":{"b_3":"B3TEST","b_4":"B4TEST"}}"#.to_string())
            } else if line.contains("/x/web-interface/nav") {
                (200, vec![], r#"{"code":-101,"data":{"wbi_img":{"img_url":"https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png","sub_url":"https://i0.hdslb.com/bfs/wbi/4932caff0ff746eab6f01bf08b70ac45.png"}}}"#.to_string())
            } else if line.contains("/getInfoByRoom") {
                (200, vec![], r#"{"code":0,"data":{"room_info":{"room_id":21452505,"title":"吉他弹唱","live_status":1,"area_name":"唱见电台"},"anchor_info":{"base_info":{"uname":"民谣馆"}}}}"#.to_string())
            } else {
                (200, vec![], r#"{"code":0,"data":{"playurl_info":{"playurl":{"g_qn_desc":[{"qn":10000,"desc":"原画"}],"stream":[{"protocol_name":"http_stream","format":[{"format_name":"flv","codec":[{"codec_name":"avc","current_qn":10000,"accept_qn":[10000],"base_url":"/live/test.flv","url_info":[{"host":"https://cn-test.bilivideo.com","extra":"?expires=1800000000"}]}]}]}]}}}}"#.to_string())
            }
        }).await;

        let adapter = BilibiliAdapter::with_base_urls(loopback_http(), &base, &base);
        let room = adapter.fetch_room_detail("21452505", None).await.unwrap();
        assert_eq!(room.creator_name, "民谣馆");
        assert!(room.is_live);
        let play = adapter
            .fetch_play_resolution("21452505", Some("10000"), None)
            .await
            .unwrap();
        assert_eq!(play.lines[0].format, StreamFormat::Flv);
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn douyu_adapter_mock_roundtrip_fetches_descriptor_and_h5_play() {
        let (base, srv) = spawn_mock_http(2, |line| {
            if line.contains("/getEncryption") {
                (200, vec![], r#"{"data":{"key":"k","rand_str":"r","enc_data":"e","enc_time":2,"expire_at":2500000000,"is_special":0}}"#.to_string())
            } else {
                (200, vec![], r#"{"error":0,"data":{"rate":0,"rtmp_cdn":"hw","rtmp_url":"https://cdn.douyu.test/live","rtmp_live":"9999.flv","multirates":[{"name":"原画","rate":0}]}}"#.to_string())
            }
        }).await;
        let adapter = DouyuAdapter::with_base_url(loopback_http(), &base);
        let play = adapter
            .fetch_play_resolution("9999", None, None)
            .await
            .unwrap();
        assert_eq!(play.lines[0].url, "https://cdn.douyu.test/live/9999.flv");
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn huya_adapter_mock_roundtrip_signs_flv_avc_and_hevc() {
        let (base, srv) = spawn_mock_http(1, |_line| {
            (200, vec![], r#"{"status":200,"data":{"liveStatus":"ON","liveData":{"introduction":"户外露营","gameFullName":"户外","bitRateInfo":[{"sDisplayName":"原画","iBitRate":0}]},"profileInfo":{"nick":"阿远","uid":12345},"stream":{"flv":{"multiLine":[{"cdnType":"AL"}]},"baseSteamInfoList":[{"sCdnType":"AL","sFlvUrl":"http://al.flv.huya.com/src","sStreamName":"s1","sFlvAntiCode":"wsTime=ffffffff&fm=JDBfJDFfJDJfJDM=","lPresenterUid":12345}]}}}"#.to_string())
        }).await;
        let adapter = HuyaAdapter::with_base_urls(loopback_http(), &base, &base);
        let play = adapter
            .fetch_play_resolution("660000", None, None)
            .await
            .unwrap();
        assert_eq!(play.lines.len(), 2);
        assert_eq!(play.lines[0].codec.as_deref(), Some("avc"));
        assert_eq!(play.lines[1].codec.as_deref(), Some("hevc"));
        assert!(play.lines[0]
            .url
            .starts_with("https://al.flv.huya.com/src/s1.flv?"));
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn twitch_youtube_and_douyin_adapters_mock_roundtrips() {
        // Twitch GQL + Usher
        let (tw_base, tw_srv) = spawn_mock_http(2, |line| {
            if line.contains("/gql") {
                (200, vec![], r#"{"data":{"streamPlaybackAccessToken":{"value":"{\"v\":1}","signature":"sig123"}}}"#.to_string())
            } else {
                (200, vec![("Content-Type", "application/vnd.apple.mpegurl".to_string())], "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=6000000,RESOLUTION=1920x1080,CODECS=\"avc1.4D402A\",VIDEO=\"chunked\"\nhttps://edge.ttvnw.net/live.m3u8\n".to_string())
            }
        }).await;
        let tw = TwitchAdapter::with_base_urls(loopback_http(), format!("{tw_base}/gql"), &tw_base);
        let tw_play = tw
            .fetch_play_resolution("tokyodj", None, None)
            .await
            .unwrap();
        assert_eq!(tw_play.lines[0].url, "https://edge.ttvnw.net/live.m3u8");
        tw_srv.await.unwrap();

        // YouTube HTML + HLS master
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let yt_port = listener.local_addr().unwrap().port();
        let yt_base = format!("http://127.0.0.1:{yt_port}");
        let yt_base_clone = yt_base.clone();
        let yt_srv = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.contains("/master.m3u8") {
                    "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080,CODECS=\"avc1.640028\"\nhttps://manifest.googlevideo.com/1080.m3u8\n".to_string()
                } else {
                    format!(
                        "<script>var ytInitialPlayerResponse = {{\"videoDetails\":{{\"videoId\":\"jfKfPfyJRdk\",\"isLive\":true}},\"streamingData\":{{\"hlsManifestUrl\":\"{yt_base_clone}/master.m3u8\"}}}};</script>"
                    )
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });
        let yt = YouTubeAdapter::with_base_url(loopback_http(), &yt_base);
        let yt_play = yt
            .fetch_play_resolution("jfKfPfyJRdk", None, None)
            .await
            .unwrap();
        assert_eq!(
            yt_play.lines[0].url,
            "https://manifest.googlevideo.com/1080.m3u8"
        );
        yt_srv.await.unwrap();

        // Douyin ttwid bootstrap + enter room
        let (dy_base, dy_srv) = spawn_mock_http(2, |line| {
            if line.contains("from_nav=1") {
                (200, vec![("Set-Cookie", "ttwid=dy_test_tok; Path=/".to_string())], "<html></html>".to_string())
            } else {
                (200, vec![], r#"{"data":{"data":[{"id_str":"80017709309","title":"舞蹈","status":2,"stream_url":{"flv_pull_url":{"FULL_HD1":"https://pull.douyin.test/live.flv"}}}]}}"#.to_string())
            }
        }).await;
        let dy = DouyinAdapter::with_base_url(loopback_http(), &dy_base);
        let dy_play = dy
            .fetch_play_resolution("80017709309", None, None)
            .await
            .unwrap();
        assert_eq!(dy_play.lines[0].url, "https://pull.douyin.test/live.flv");
        dy_srv.await.unwrap();
    }
}
