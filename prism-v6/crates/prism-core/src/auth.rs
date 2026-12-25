//! Data-driven visible WebView login specs (Android WebView / Windows WebView2) and
//! strict cookie domain scopes for platforms that require user account authentication
//! or region verification.

use prism_core_types::AuthLoginSpec;

const DESKTOP_CHROME_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
const MOBILE_ANDROID_UA: &str =
    "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Mobile Safari/537.36";

fn spec(
    platform_id: &str,
    login_url: &str,
    cookie_domains: &[&str],
    required_cookie_names: &[&str],
    success_url_hints: &[&str],
    user_agent: &str,
    private_mode_required: bool,
) -> AuthLoginSpec {
    AuthLoginSpec {
        platform_id: platform_id.to_string(),
        login_url: login_url.to_string(),
        cookie_domains: cookie_domains.iter().map(|s| (*s).to_string()).collect(),
        required_cookie_names: required_cookie_names
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        success_url_hints: success_url_hints.iter().map(|s| (*s).to_string()).collect(),
        user_agent: user_agent.to_string(),
        private_mode_required,
    }
}

/// Returns the visible WebView login specification for a platform, if supported.
pub fn auth_login_spec(platform_id: &str) -> Option<AuthLoginSpec> {
    let key = platform_id.trim().to_ascii_lowercase();
    match key.as_str() {
        "bilibili" => Some(spec(
            "bilibili",
            "https://passport.bilibili.com/login",
            &["bilibili.com", "live.bilibili.com"],
            &["SESSDATA"],
            &["https://www.bilibili.com", "https://live.bilibili.com"],
            DESKTOP_CHROME_UA,
            false,
        )),
        "douyu" => Some(spec(
            "douyu",
            "https://www.douyu.com/",
            &["douyu.com"],
            &["acf_auth"],
            &["https://www.douyu.com/"],
            DESKTOP_CHROME_UA,
            false,
        )),
        "huya" => Some(spec(
            "huya",
            "https://www.huya.com/",
            &["huya.com"],
            &["udb_uid"],
            &["https://www.huya.com/"],
            DESKTOP_CHROME_UA,
            false,
        )),
        "douyin" => Some(spec(
            "douyin",
            "https://live.douyin.com/",
            &["douyin.com", "live.douyin.com"],
            &["ttwid"],
            &["https://live.douyin.com/"],
            DESKTOP_CHROME_UA,
            false,
        )),
        "twitch" => Some(spec(
            "twitch",
            "https://www.twitch.tv/login",
            &["twitch.tv"],
            &["auth-token"],
            &["https://www.twitch.tv/"],
            DESKTOP_CHROME_UA,
            false,
        )),
        "youtube" => Some(spec(
            "youtube",
            "https://accounts.google.com/ServiceLogin?service=youtube",
            &["youtube.com", "google.com"],
            &["SAPISID"],
            &["https://www.youtube.com/"],
            DESKTOP_CHROME_UA,
            false,
        )),
        "chzzk" => Some(spec(
            "chzzk",
            "https://nid.naver.com/nidlogin.login?url=https%3A%2F%2Fchzzk.naver.com%2F",
            &["naver.com", "chzzk.naver.com"],
            &["NID_AUT", "NID_SES"],
            &["https://chzzk.naver.com/"],
            DESKTOP_CHROME_UA,
            false,
        )),
        "kuaishou" => Some(spec(
            "kuaishou",
            "https://passport.kuaishou.com/pc/account/login/",
            &["kuaishou.com", "live.kuaishou.com"],
            &["userId"],
            &["https://live.kuaishou.com/", "https://www.kuaishou.com/"],
            DESKTOP_CHROME_UA,
            false,
        )),
        "kick" => Some(spec(
            "kick",
            "https://kick.com/",
            &["kick.com"],
            &[],
            &["https://kick.com/"],
            DESKTOP_CHROME_UA,
            false,
        )),
        "fc2live" => Some(spec(
            "fc2live",
            "https://live.fc2.com/login/",
            &["fc2.com", "id.fc2.com", "live.fc2.com"],
            &[],
            &["https://live.fc2.com/"],
            DESKTOP_CHROME_UA,
            false,
        )),
        "pandalive" => Some(spec(
            "pandalive",
            "https://www.pandalive.co.kr/",
            &["pandalive.co.kr"],
            &[],
            &["https://www.pandalive.co.kr/"],
            DESKTOP_CHROME_UA,
            false,
        )),
        "soop" => Some(spec(
            "soop",
            "https://login.sooplive.co.kr/afreeca/login.php",
            &["sooplive.co.kr", "sooplive.com"],
            &[],
            &["https://www.sooplive.co.kr/", "https://www.sooplive.com/"],
            DESKTOP_CHROME_UA,
            false,
        )),
        "niconico" => Some(spec(
            "niconico",
            "https://account.nicovideo.jp/login?site=nicolive",
            &["nicovideo.jp", "live.nicovideo.jp"],
            &["user_session"],
            &["https://live.nicovideo.jp/"],
            DESKTOP_CHROME_UA,
            false,
        )),
        "twitcasting" => Some(spec(
            "twitcasting",
            "https://twitcasting.tv/",
            &["twitcasting.tv"],
            &[],
            &["https://twitcasting.tv/"],
            DESKTOP_CHROME_UA,
            false,
        )),
        "xiaohongshu" => Some(spec(
            "xiaohongshu",
            "https://www.xiaohongshu.com/",
            &["xiaohongshu.com"],
            &["web_session"],
            &["https://www.xiaohongshu.com/"],
            MOBILE_ANDROID_UA,
            false,
        )),
        _ => None,
    }
}

/// Returns allowed cookie domains for strict scoping when importing cookies.
pub fn cookie_domains_for_platform(platform_id: &str) -> Vec<String> {
    auth_login_spec(platform_id)
        .map(|s| s.cookie_domains)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_https_webview_login_specs_and_domains() {
        let chzzk = auth_login_spec("chzzk").unwrap();
        assert!(chzzk.login_url.starts_with("https://"));
        assert!(chzzk.cookie_domains.iter().any(|d| d == "naver.com"));
        assert_eq!(chzzk.required_cookie_names, vec!["NID_AUT", "NID_SES"]);

        let nico = auth_login_spec("niconico").unwrap();
        assert!(nico.cookie_domains.iter().any(|d| d == "nicovideo.jp"));

        let kuaishou = auth_login_spec("kuaishou").unwrap();
        assert!(kuaishou.login_url.starts_with("https://"));
        assert!(kuaishou.cookie_domains.iter().any(|d| d == "kuaishou.com"));

        let kick = auth_login_spec("kick").unwrap();
        assert!(kick.login_url.starts_with("https://"));
        assert!(kick.cookie_domains.iter().any(|d| d == "kick.com"));

        let fc2 = auth_login_spec("fc2live").unwrap();
        assert_eq!(fc2.login_url, "https://live.fc2.com/login/");
        assert!(fc2.cookie_domains.iter().any(|d| d == "id.fc2.com"));

        assert!(auth_login_spec("unknown_platform").is_none());
    }
}
