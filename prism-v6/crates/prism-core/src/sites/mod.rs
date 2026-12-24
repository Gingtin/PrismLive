pub mod acfun;
pub mod baidulive;
pub mod bigo;
pub mod bilibili;
pub mod cc;
pub mod chzzk;
pub mod douyin;
pub mod douyu;
pub mod fc2live;
pub mod huya;
pub mod inke;
pub mod jdlive;
pub mod kick;
pub mod kilakila;
pub mod kuaishou;
pub mod kugoulive;
pub mod liveme;
pub mod looklive;
pub mod missevan;
pub mod niconico;
pub mod pandalive;
pub mod picarto;
pub mod seventeenlive;
pub mod showroom;
pub mod sixroom;
pub mod soop;
pub mod steambroadcast;
pub mod tiktok;
pub mod twitcasting;
pub mod twitch;
pub mod weibo;
pub mod xiaohongshu;
pub mod youtube;
pub mod yy;

pub use acfun::AcfunSite;
pub use baidulive::BaiduLiveSite;
pub use bigo::BigoSite;
pub use bilibili::BilibiliSite;
pub use cc::CcSite;
pub use chzzk::ChzzkSite;
pub use douyin::DouyinSite;
pub use douyu::DouyuSite;
pub use fc2live::Fc2LiveSite;
pub use huya::HuyaSite;
pub use inke::InkeSite;
pub use jdlive::JdLiveSite;
pub use kick::KickSite;
pub use kilakila::KilakilaSite;
pub use kuaishou::KuaishouSite;
pub use kugoulive::KugouLiveSite;
pub use liveme::LiveMeSite;
pub use looklive::LookLiveSite;
pub use missevan::MissevanSite;
pub use niconico::NiconicoSite;
pub use pandalive::PandaLiveSite;
pub use picarto::PicartoSite;
pub use seventeenlive::SeventeenLiveSite;
pub use showroom::ShowroomSite;
pub use sixroom::SixRoomSite;
pub use soop::SoopSite;
pub use steambroadcast::SteamBroadcastSite;
pub use tiktok::TikTokSite;
pub use twitcasting::TwitcastingSite;
pub use twitch::TwitchSite;
pub use weibo::WeiboSite;
pub use xiaohongshu::XiaohongshuSite;
pub use youtube::YouTubeSite;
pub use yy::YySite;

use url::Url;

/// Extracts the first `http://` or `https://` URL from arbitrary share text,
/// matching schemes case-insensitively and stripping trailing CJK/ASCII punctuation.
pub(crate) fn extract_first_url(input: &str) -> Option<Url> {
    let bytes = input.as_bytes();
    let mut url_start: Option<usize> = None;
    for i in 0..bytes.len() {
        if bytes[i..].len() >= 8 && bytes[i..i + 8].eq_ignore_ascii_case(b"https://") {
            url_start = Some(i);
            break;
        }
        if bytes[i..].len() >= 7 && bytes[i..i + 7].eq_ignore_ascii_case(b"http://") {
            url_start = Some(i);
            break;
        }
    }
    let start = url_start?;
    let token = input[start..].split_whitespace().next()?;
    let trimmed = token.trim_end_matches(|c: char| {
        matches!(
            c,
            ',' | '.'
                | ';'
                | '!'
                | ')'
                | ']'
                | '}'
                | '>'
                | '"'
                | '\''
                | '，'
                | '。'
                | '！'
                | '；'
                | '）'
                | '】'
                | '》'
                | '、'
        )
    });
    Url::parse(trimmed).ok()
}
