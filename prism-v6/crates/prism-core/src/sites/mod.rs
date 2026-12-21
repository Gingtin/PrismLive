pub mod bilibili;
pub mod douyin;
pub mod douyu;
pub mod huya;
pub mod twitch;
pub mod youtube;

pub use bilibili::BilibiliSite;
pub use douyin::DouyinSite;
pub use douyu::DouyuSite;
pub use huya::HuyaSite;
pub use twitch::TwitchSite;
pub use youtube::YouTubeSite;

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
