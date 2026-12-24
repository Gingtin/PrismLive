//! Bigo Live adapter: public directory `OInterfaceWeb/vedioList/72`,
//! OpenSSL EVP_BytesToKey AES-256-CBC web token handshake (`webjs/t`, `webjs/status`),
//! studio lookup (`studio/getInternalStudioInfo`), and pure-Rust `BigoHlsProtection` helpers.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use bytes::Bytes;
use cbc::Encryptor;
use prism_core_types::{
    AspectProfile, ContentRating, DanmakuEndpoint, LiveRoomPage, PlayLine, PlayQuality,
    PlayResolution, PrismError, PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde_json::{json, Value};
use url::Url;

use crate::crypto::{md5_digest, percent_encode_component};
use crate::{DomainClassifier, LiveSite};

type Aes256CbcEnc = Encryptor<aes::Aes256>;

pub const BIGO_WEB_ORIGIN: &str = "https://www.bigo.tv";
pub const BIGO_API_ORIGIN: &str = "https://ta.bigo.tv";
pub const BIGO_TOKEN_ORIGIN: &str = "https://sec.bigo.sg";
pub const BIGO_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
const BIGO_TOKEN_PASSPHRASE: &[u8] = b"undefinedval0x01";
const BIGO_RESERVED_PATHS: &[&str] = &[
    "about", "download", "index", "live", "login", "search", "signup",
];
const BIGO_DIRECTORY_PAGE_SIZE: usize = 20;
pub const BIGO_HLS_PREFIX_BYTES: usize = 376;

static NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);

fn is_site_id(value: &str) -> bool {
    let mut chars = value.bytes();
    let Some(first) = chars.next() else {
        return false;
    };
    if value.len() > 64 || !(first.is_ascii_alphanumeric() || first == b'_') {
        return false;
    }
    chars.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn looks_like_id(query: &str) -> bool {
    is_site_id(query)
        && query
            .bytes()
            .any(|b| b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-'))
}

fn is_digits(value: &str, max_len: usize) -> bool {
    !value.is_empty() && value.len() <= max_len && value.bytes().all(|b| b.is_ascii_digit())
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn headers() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("origin".to_string(), BIGO_WEB_ORIGIN.to_string());
    h.insert("referer".to_string(), format!("{BIGO_WEB_ORIGIN}/"));
    h.insert("user-agent".to_string(), BIGO_UA.to_string());
    h.insert(
        "accept".to_string(),
        "application/json, text/javascript, */*; q=0.01".to_string(),
    );
    h.insert(
        "accept-language".to_string(),
        "zh-CN,zh;q=0.9,en;q=0.8".to_string(),
    );
    h.insert("x-requested-with".to_string(), "XMLHttpRequest".to_string());
    h
}

fn media_headers() -> BTreeMap<String, String> {
    headers().into_iter().collect()
}

fn normalize_picture(value: Option<&Value>) -> Option<String> {
    let raw = value.and_then(Value::as_str)?.trim();
    if raw.is_empty() {
        return None;
    }
    let uri = Url::parse(raw).ok()?;
    if !matches!(uri.scheme(), "http" | "https")
        || uri.host_str().is_none()
        || !uri.username().is_empty()
        || uri.password().is_some()
        || uri.fragment().is_some()
    {
        return None;
    }
    Some(uri.to_string())
}

fn pseudo_random_bytes<const N: usize>(tag: &[u8]) -> [u8; N] {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut seed = Vec::with_capacity(64);
    seed.extend_from_slice(&now.to_le_bytes());
    seed.extend_from_slice(&seq.to_le_bytes());
    seed.extend_from_slice(tag);
    // Mix process-local entropy from RandomState without pulling extra crates.
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let rs = RandomState::new();
    let mut hasher = rs.build_hasher();
    hasher.write(&seed);
    seed.extend_from_slice(&hasher.finish().to_le_bytes());

    let mut out = [0u8; N];
    let mut filled = 0usize;
    let mut round = 0u8;
    while filled < N {
        seed.push(round);
        let d = md5_digest(&seed);
        let take = (N - filled).min(d.len());
        out[filled..filled + take].copy_from_slice(&d[..take]);
        filled += take;
        round = round.wrapping_add(1);
    }
    out
}

fn callback_name() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = NONCE_COUNTER.fetch_add(1, Ordering::Relaxed) % 1_000_000;
    format!("jsonpcallback_{ms}_{seq}")
}

/// OpenSSL `EVP_BytesToKey` with MD5 and a single round (48 bytes = 32-byte key + 16-byte IV).
fn evp_bytes_to_key(password: &[u8], salt: &[u8; 8]) -> [u8; 48] {
    let mut out = [0u8; 48];
    let mut prev: Vec<u8> = Vec::new();
    let mut offset = 0usize;
    while offset < 48 {
        let mut buf = Vec::with_capacity(prev.len() + password.len() + salt.len());
        buf.extend_from_slice(&prev);
        buf.extend_from_slice(password);
        buf.extend_from_slice(salt);
        let d = md5_digest(&buf);
        let take = (48 - offset).min(16);
        out[offset..offset + take].copy_from_slice(&d[..take]);
        offset += take;
        prev = d.to_vec();
    }
    out
}

/// Builds the encrypted `data` query parameter expected by `sec.bigo.sg/v1/webjs/status`.
pub fn build_token_data(timestamp: &str, salt: &[u8; 8], nonce_hex: &str) -> PrismResult<String> {
    if !is_digits(timestamp, 20) {
        return Err(PrismError::InvalidArgument(format!(
            "invalid bigo server timestamp `{timestamp}`"
        )));
    }
    if nonce_hex.len() != 32 || !nonce_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(PrismError::InvalidArgument(
            "bigo nonce must be 32 hex chars".to_string(),
        ));
    }
    let payload = json!({
        "dr": nonce_hex.to_ascii_lowercase(),
        "business": "bigolive-video",
        "scene": "",
        "at_time": timestamp,
        "ver": "2.0"
    })
    .to_string();

    let derived = evp_bytes_to_key(BIGO_TOKEN_PASSPHRASE, salt);
    let mut key = [0u8; 32];
    let mut iv = [0u8; 16];
    key.copy_from_slice(&derived[..32]);
    iv.copy_from_slice(&derived[32..48]);

    let enc = Aes256CbcEnc::new(&key.into(), &iv.into());
    let mut buf = vec![0u8; payload.len() + 16];
    buf[..payload.len()].copy_from_slice(payload.as_bytes());
    let ct = enc
        .encrypt_padded_mut::<Pkcs7>(&mut buf, payload.len())
        .map_err(|e| PrismError::Parse {
            platform: "bigo".to_string(),
            message: format!("token aes-256-cbc encrypt failed: {e}"),
        })?;

    let mut salted = Vec::with_capacity(16 + ct.len());
    salted.extend_from_slice(b"Salted__");
    salted.extend_from_slice(salt);
    salted.extend_from_slice(ct);
    Ok(BASE64.encode(salted))
}

fn parse_jsonp(body: &str, callback: &str, what: &str) -> PrismResult<Value> {
    let trimmed = body.trim();
    let prefix = format!("{callback}(");
    let inner = trimmed
        .strip_prefix(&prefix)
        .and_then(|s| s.strip_suffix(");"))
        .ok_or_else(|| PrismError::Parse {
            platform: "bigo".to_string(),
            message: format!("{what}: unexpected JSONP envelope"),
        })?;
    let val: Value = serde_json::from_str(inner).map_err(|e| PrismError::Parse {
        platform: "bigo".to_string(),
        message: format!("{what}: invalid JSONP JSON: {e}"),
    })?;
    if !val.is_object() {
        return Err(PrismError::Parse {
            platform: "bigo".to_string(),
            message: format!("{what}: JSONP payload is not an object"),
        });
    }
    Ok(val)
}

/// Extracts the `SEED` integer from `#EXT-X-BIGO-WEB-PROTECTION:...` in a media playlist.
/// Returns `Ok(None)` when the playlist is unprotected.
pub fn bigo_hls_protection_seed(playlist: &str) -> PrismResult<Option<u32>> {
    for line in playlist.lines() {
        let trimmed = line.trim();
        if trimmed.len() >= 27 && trimmed[..27].eq_ignore_ascii_case("#EXT-X-BIGO-WEB-PROTECTION:")
        {
            let attrs = trimmed[27..].trim();
            for part in attrs.split(',') {
                let kv = part.trim();
                if kv.len() > 5 && kv[..5].eq_ignore_ascii_case("SEED=") {
                    let raw = kv[5..].trim();
                    let seed = raw.parse::<u32>().map_err(|_| PrismError::Parse {
                        platform: "bigo".to_string(),
                        message: format!("invalid Bigo HLS protection seed `{raw}`"),
                    })?;
                    return Ok(Some(seed));
                }
            }
            return Err(PrismError::Parse {
                platform: "bigo".to_string(),
                message: format!("missing SEED in Bigo HLS protection tag `{attrs}`"),
            });
        }
    }
    Ok(None)
}

/// Applies Bigo's symmetric xorshift descramble/scramble to the first two 188-byte TS packets.
pub fn bigo_hls_transform_prefix(segment: &mut [u8], seed: u32) -> PrismResult<()> {
    if segment.len() < BIGO_HLS_PREFIX_BYTES {
        return Err(PrismError::Parse {
            platform: "bigo".to_string(),
            message: "truncated Bigo HLS segment".to_string(),
        });
    }
    for packet in 0..2u32 {
        let mut state = seed ^ (packet.wrapping_add(1).wrapping_mul(2_654_435_769));
        if state == 0 {
            state = 1_831_565_813;
        }
        for offset in 0..16usize {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let mask = (state & 0xff) as u8;
            let idx = (packet as usize) * 188 + offset;
            if let Some(byte) = segment.get_mut(idx) {
                *byte ^= if mask == 0 { 165 } else { mask };
            }
        }
    }
    Ok(())
}

fn check_http_status(status: u16, what: &str) -> PrismResult<()> {
    match status {
        200 => Ok(()),
        401 | 403 => Err(PrismError::SecurityPolicy(format!(
            "bigo {what}: HTTP {status}"
        ))),
        404 => Err(PrismError::NotFound(format!("bigo {what}: HTTP 404"))),
        429 => Err(PrismError::RateLimited(format!("bigo {what}: HTTP 429"))),
        other => Err(PrismError::Network(format!("bigo {what}: HTTP {other}"))),
    }
}

fn parse_directory_card(row: &Value) -> Option<RoomSnapshot> {
    let site_id = row.get("bigo_id").and_then(Value::as_str)?;
    if !is_site_id(site_id) {
        return None;
    }
    let owner = json_i64(row.get("owner")?)?;
    if owner < 1 {
        return None;
    }
    let broadcast = json_i64(row.get("room_id")?)?;
    if broadcast < 1 {
        return None;
    }
    let topic = row
        .get("room_topic")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let nick = row
        .get("nick_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let title = if topic.is_empty() { nick } else { topic }.to_string();
    let locked = json_i64(row.get("is_locked")?)? == 1;
    let mut metadata = BTreeMap::new();
    metadata.insert("owner_id".to_string(), owner.to_string());
    metadata.insert("broadcast_room_id".to_string(), broadcast.to_string());
    if let Some(viewers) = row.get("user_count").and_then(json_i64) {
        metadata.insert("online_viewers".to_string(), viewers.to_string());
    }
    if locked {
        metadata.insert("restriction".to_string(), "password".to_string());
    }
    Some(RoomSnapshot {
        platform_id: "bigo".to_string(),
        room_id: site_id.to_string(),
        title: title.clone(),
        creator_name: if nick.is_empty() { site_id } else { nick }.to_string(),
        cover_url: normalize_picture(row.get("cover_m")),
        is_live: true,
        domain: DomainClassifier::classify("Bigo Live", &[title]),
        aspect: AspectProfile::Portrait9x16,
        language: None,
        content_rating: ContentRating::General,
        tags: vec!["Bigo Live".to_string()],
        metadata,
    })
}

fn validate_hls_url(raw: &str) -> PrismResult<Url> {
    let uri = Url::parse(raw).map_err(|_| PrismError::Parse {
        platform: "bigo".to_string(),
        message: "getInternalStudioInfo: invalid hls_src URL".to_string(),
    })?;
    if uri.scheme() != "https"
        || uri.host_str().is_none()
        || !uri.username().is_empty()
        || uri.password().is_some()
        || uri.fragment().is_some()
        || !uri.path().to_ascii_lowercase().ends_with(".m3u8")
    {
        return Err(PrismError::Parse {
            platform: "bigo".to_string(),
            message: "getInternalStudioInfo: hls_src is not a valid https .m3u8 URL".to_string(),
        });
    }
    Ok(uri)
}

#[derive(Debug, Clone)]
enum BigoAccess {
    Public,
    LoginRequired,
    Password,
    Paid,
}

#[derive(Debug, Clone)]
struct BigoStudio {
    site_id: String,
    owner_id: i64,
    access: BigoAccess,
    alive: Option<bool>,
    broadcast_id: Option<String>,
    nickname: String,
    title: String,
    category: String,
    avatar: Option<String>,
    snapshot: Option<String>,
    hls: Option<Url>,
    complete: bool,
}

fn parse_studio(body: &str, requested_site_id: &str) -> PrismResult<BigoStudio> {
    let root: Value = serde_json::from_str(body).map_err(|e| PrismError::Parse {
        platform: "bigo".to_string(),
        message: format!("getInternalStudioInfo: invalid JSON: {e}"),
    })?;
    let code = root
        .get("code")
        .and_then(json_i64)
        .ok_or_else(|| PrismError::Parse {
            platform: "bigo".to_string(),
            message: "getInternalStudioInfo: missing code".to_string(),
        })?;
    if code != 0 {
        let msg = root.get("msg").and_then(Value::as_str).unwrap_or("");
        return Err(PrismError::Parse {
            platform: "bigo".to_string(),
            message: format!("getInternalStudioInfo: code {code} {msg}"),
        });
    }
    let data = root
        .get("data")
        .and_then(Value::as_object)
        .ok_or_else(|| PrismError::Parse {
            platform: "bigo".to_string(),
            message: "getInternalStudioInfo: missing data object".to_string(),
        })?;
    if data.get("uid").is_none_or(Value::is_null)
        && data.get("clientBigoId").is_none_or(Value::is_null)
    {
        return Err(PrismError::NotFound(format!(
            "bigo: no studio for `{requested_site_id}`"
        )));
    }
    let owner_id = data
        .get("uid")
        .and_then(json_i64)
        .filter(|&v| v >= 1)
        .ok_or_else(|| PrismError::Parse {
            platform: "bigo".to_string(),
            message: "getInternalStudioInfo: invalid uid".to_string(),
        })?;
    let need_login = data
        .get("needLogin")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let pass_room_opt = data.get("passRoom").and_then(Value::as_bool);
    let paid_str = data.get("isPaidShow").and_then(Value::as_str).unwrap_or("");
    let is_paid = paid_str == "1";
    let alive_raw = data.get("alive").and_then(json_i64).unwrap_or(0) == 1;
    let access = if need_login {
        BigoAccess::LoginRequired
    } else if pass_room_opt.unwrap_or(false) {
        BigoAccess::Password
    } else if is_paid {
        BigoAccess::Paid
    } else {
        BigoAccess::Public
    };
    let site_id = data
        .get("clientBigoId")
        .and_then(Value::as_str)
        .filter(|s| is_site_id(s))
        .ok_or_else(|| PrismError::Parse {
            platform: "bigo".to_string(),
            message: "getInternalStudioInfo: invalid clientBigoId".to_string(),
        })?
        .to_string();
    let broadcast_id = data
        .get("roomId")
        .and_then(|v| {
            v.as_str()
                .map(ToString::to_string)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })
        .filter(|s| !s.is_empty() && s != "0" && is_digits(s, 32));
    let hls = match data.get("hls_src").and_then(Value::as_str) {
        Some(raw) if !raw.is_empty() => Some(validate_hls_url(raw)?),
        _ => None,
    };
    let alive = match access {
        BigoAccess::LoginRequired => None,
        BigoAccess::Password | BigoAccess::Paid => {
            if alive_raw {
                Some(true)
            } else {
                None
            }
        }
        BigoAccess::Public => Some(alive_raw),
    };
    Ok(BigoStudio {
        site_id,
        owner_id,
        access,
        alive,
        broadcast_id,
        nickname: data
            .get("nick_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        title: data
            .get("roomTopic")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        category: data
            .get("gameTitle")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        avatar: normalize_picture(data.get("avatar")),
        snapshot: normalize_picture(data.get("snapshot")),
        hls,
        complete: pass_room_opt.is_some(),
    })
}

fn studio_to_snapshot(studio: &BigoStudio) -> RoomSnapshot {
    let mut metadata = BTreeMap::new();
    metadata.insert("owner_id".to_string(), studio.owner_id.to_string());
    if let Some(ref bid) = studio.broadcast_id {
        metadata.insert("broadcast_room_id".to_string(), bid.clone());
    }
    if let Some(ref avatar) = studio.avatar {
        metadata.insert("avatar_url".to_string(), avatar.clone());
    }
    match studio.access {
        BigoAccess::LoginRequired => {
            metadata.insert("restriction".to_string(), "needs_login".to_string());
        }
        BigoAccess::Password => {
            metadata.insert("restriction".to_string(), "password".to_string());
        }
        BigoAccess::Paid => {
            metadata.insert("restriction".to_string(), "paid".to_string());
        }
        BigoAccess::Public => {}
    }
    let title = if studio.title.is_empty() {
        studio.nickname.clone()
    } else {
        studio.title.clone()
    };
    let cat = if studio.category.is_empty() {
        "Bigo Live"
    } else {
        &studio.category
    };
    RoomSnapshot {
        platform_id: "bigo".to_string(),
        room_id: studio.site_id.clone(),
        title: title.clone(),
        creator_name: if studio.nickname.is_empty() {
            studio.site_id.clone()
        } else {
            studio.nickname.clone()
        },
        cover_url: studio.snapshot.clone().or_else(|| studio.avatar.clone()),
        is_live: studio.alive == Some(true),
        domain: DomainClassifier::classify(cat, &[title]),
        aspect: AspectProfile::Portrait9x16,
        language: None,
        content_rating: ContentRating::General,
        tags: vec![cat.to_string()],
        metadata,
    }
}

pub struct BigoSite;

impl LiveSite for BigoSite {
    fn platform_id(&self) -> &'static str {
        "bigo"
    }

    fn display_name(&self) -> &'static str {
        "Bigo Live"
    }

    fn try_parse_url(&self, raw_url: &str) -> Option<String> {
        let uri = crate::sites::extract_first_url(raw_url)?;
        if !matches!(uri.scheme(), "http" | "https")
            || !uri.username().is_empty()
            || uri.password().is_some()
        {
            return None;
        }
        let host = uri.host_str()?.to_ascii_lowercase();
        if host != "bigo.tv" && !host.ends_with(".bigo.tv") {
            return None;
        }
        let segs: Vec<&str> = uri.path_segments()?.filter(|s| !s.is_empty()).collect();
        let candidate = match segs.as_slice() {
            [id] => *id,
            [lang, id] if lang.len() == 2 && lang.bytes().all(|b| b.is_ascii_alphabetic()) => *id,
            _ => return None,
        };
        if BIGO_RESERVED_PATHS.contains(&candidate.to_ascii_lowercase().as_str()) {
            return None;
        }
        is_site_id(candidate).then(|| candidate.to_string())
    }

    fn parse_room_id(&self, raw: &str) -> PrismResult<String> {
        let trimmed = raw.trim();
        if let Some(id) = self.try_parse_url(trimmed) {
            return Ok(id);
        }
        if is_site_id(trimmed) {
            return Ok(trimmed.to_string());
        }
        Err(PrismError::InvalidArgument(format!(
            "invalid bigo room id `{trimmed}`"
        )))
    }
}

pub struct BigoAdapter {
    http: Arc<StealthTlsClient>,
    api_origin: String,
    token_origin: String,
}

impl BigoAdapter {
    pub fn new(http: Arc<StealthTlsClient>) -> Self {
        Self {
            http,
            api_origin: BIGO_API_ORIGIN.to_string(),
            token_origin: BIGO_TOKEN_ORIGIN.to_string(),
        }
    }

    pub fn with_base_urls(
        http: Arc<StealthTlsClient>,
        api_origin: impl Into<String>,
        token_origin: impl Into<String>,
    ) -> Self {
        Self {
            http,
            api_origin: api_origin.into().trim_end_matches('/').to_string(),
            token_origin: token_origin.into().trim_end_matches('/').to_string(),
        }
    }

    async fn get_text(&self, url: &str, what: &str) -> PrismResult<String> {
        let resp = self
            .http
            .send_request_full(
                Method::GET,
                url,
                &headers(),
                None,
                "bigo",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        check_http_status(resp.status, what)?;
        Ok(String::from_utf8_lossy(&resp.body).into_owned())
    }

    async fn fetch_web_token(&self) -> PrismResult<String> {
        let cb1 = callback_name();
        let t_url = format!("{}/v1/webjs/t?callback={cb1}", self.token_origin);
        let t_body = self.get_text(&t_url, "webjs/t").await?;
        let t_json = parse_jsonp(&t_body, &cb1, "webjs/t")?;
        if t_json.get("code").and_then(json_i64).is_none() {
            return Err(PrismError::Parse {
                platform: "bigo".to_string(),
                message: "webjs/t: missing code".to_string(),
            });
        }
        let ts = t_json
            .get("time")
            .and_then(Value::as_str)
            .filter(|s| is_digits(s, 20))
            .ok_or_else(|| PrismError::Parse {
                platform: "bigo".to_string(),
                message: "webjs/t: invalid server time".to_string(),
            })?;

        let salt = pseudo_random_bytes::<8>(b"bigo-salt");
        let nonce_raw = pseudo_random_bytes::<16>(b"bigo-nonce");
        let mut nonce_hex = String::with_capacity(32);
        for b in nonce_raw {
            let hi = b >> 4;
            let lo = b & 0x0f;
            nonce_hex.push(if hi < 10 {
                (b'0' + hi) as char
            } else {
                (b'a' + (hi - 10)) as char
            });
            nonce_hex.push(if lo < 10 {
                (b'0' + lo) as char
            } else {
                (b'a' + (lo - 10)) as char
            });
        }
        let data_param = build_token_data(ts, &salt, &nonce_hex)?;

        let cb2 = callback_name();
        let s_url = format!(
            "{}/v1/webjs/status?callback={cb2}&data={}",
            self.token_origin,
            percent_encode_component(&data_param)
        );
        let s_body = self.get_text(&s_url, "webjs/status").await?;
        let s_json = parse_jsonp(&s_body, &cb2, "webjs/status")?;
        let token = s_json
            .get("token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= 4096)
            .ok_or_else(|| {
                let code = s_json.get("code").and_then(json_i64);
                let msg = s_json.get("msg").and_then(Value::as_str).unwrap_or("");
                PrismError::Parse {
                    platform: "bigo".to_string(),
                    message: format!("webjs/status: missing token (code={code:?}, msg={msg})"),
                }
            })?;
        Ok(token.to_string())
    }

    async fn post_studio(&self, site_id: &str, token: &str) -> PrismResult<BigoStudio> {
        let url = format!(
            "{}/official_website/studio/getInternalStudioInfo?siteId={}&verify=&token={}",
            self.api_origin,
            percent_encode_component(site_id),
            percent_encode_component(token)
        );
        let resp = self
            .http
            .send_request_full(
                Method::POST,
                &url,
                &headers(),
                Some(Bytes::new()),
                "bigo",
                NetworkMode::ProxyRecommended,
            )
            .await?;
        check_http_status(resp.status, "getInternalStudioInfo")?;
        let body = String::from_utf8_lossy(&resp.body);
        parse_studio(&body, site_id)
    }

    async fn fetch_studio(&self, room_id: &str) -> PrismResult<BigoStudio> {
        let site_id = BigoSite.parse_room_id(room_id)?;
        let token = self.fetch_web_token().await?;
        let first = self.post_studio(&site_id, &token).await?;
        if !matches!(first.access, BigoAccess::LoginRequired) {
            return Ok(first);
        }
        // Retry once with the same token for state resolution when Bigo flags needLogin transiently.
        let again = self.post_studio(&site_id, &token).await?;
        if matches!(again.access, BigoAccess::LoginRequired) {
            return Ok(first);
        }
        Ok(BigoStudio {
            access: BigoAccess::LoginRequired,
            hls: None,
            complete: false,
            ..again
        })
    }

    async fn fetch_directory_all(&self) -> PrismResult<Vec<RoomSnapshot>> {
        let url = format!(
            "{}/official_website/OInterfaceWeb/vedioList/72?tabType=00&fetchNum=10&lang=en&countryCode=US",
            self.api_origin
        );
        let body = self.get_text(&url, "vedioList").await?;
        let root: Value = serde_json::from_str(&body).map_err(|e| PrismError::Parse {
            platform: "bigo".to_string(),
            message: format!("vedioList: invalid JSON: {e}"),
        })?;
        let data = root.get("data").ok_or_else(|| PrismError::Parse {
            platform: "bigo".to_string(),
            message: "vedioList: missing data".to_string(),
        })?;
        if data.get("resCode").and_then(Value::as_str) != Some("0") {
            return Err(PrismError::Parse {
                platform: "bigo".to_string(),
                message: "vedioList: non-zero resCode".to_string(),
            });
        }
        let rows = data
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(|| PrismError::Parse {
                platform: "bigo".to_string(),
                message: "vedioList: missing rows list".to_string(),
            })?;
        let mut seen_ids = HashSet::new();
        let mut rooms = Vec::new();
        for row in rows {
            if let Some(card) = parse_directory_card(row) {
                if seen_ids.insert(card.room_id.to_ascii_lowercase()) {
                    rooms.push(card);
                }
            }
        }
        if !rows.is_empty() && rooms.is_empty() {
            return Err(PrismError::Parse {
                platform: "bigo".to_string(),
                message: "vedioList: no readable rows".to_string(),
            });
        }
        Ok(rooms)
    }

    pub async fn fetch_popular(&self, page: u32) -> PrismResult<LiveRoomPage> {
        let p = page.max(1) as usize;
        let all = self.fetch_directory_all().await?;
        let start = (p - 1) * BIGO_DIRECTORY_PAGE_SIZE;
        if start >= all.len() {
            return Ok(LiveRoomPage {
                rooms: Vec::new(),
                has_more: false,
            });
        }
        let end = (start + BIGO_DIRECTORY_PAGE_SIZE).min(all.len());
        Ok(LiveRoomPage {
            rooms: all[start..end].to_vec(),
            has_more: end < all.len(),
        })
    }

    pub async fn search_rooms(&self, keyword: &str, page: u32) -> PrismResult<LiveRoomPage> {
        if page > 1 {
            return Ok(LiveRoomPage {
                rooms: Vec::new(),
                has_more: false,
            });
        }
        let query = keyword.trim();
        if query.is_empty() {
            return Ok(LiveRoomPage {
                rooms: Vec::new(),
                has_more: false,
            });
        }
        if let Some(id) = BigoSite.try_parse_url(query) {
            return match self.fetch_room_detail(&id, None).await {
                Ok(room) => Ok(LiveRoomPage {
                    rooms: vec![room],
                    has_more: false,
                }),
                Err(PrismError::NotFound(_)) => Ok(LiveRoomPage {
                    rooms: Vec::new(),
                    has_more: false,
                }),
                Err(e) => Err(e),
            };
        }
        if looks_like_id(query) {
            if let Ok(room) = self.fetch_room_detail(query, None).await {
                return Ok(LiveRoomPage {
                    rooms: vec![room],
                    has_more: false,
                });
            }
        }
        let needle = query.to_ascii_lowercase();
        let all = self.fetch_directory_all().await?;
        let matches: Vec<RoomSnapshot> = all
            .into_iter()
            .filter(|r| {
                r.creator_name.to_ascii_lowercase().contains(&needle)
                    || r.title.to_ascii_lowercase().contains(&needle)
                    || r.room_id.eq_ignore_ascii_case(query)
            })
            .collect();
        if !matches.is_empty() || !is_site_id(query) {
            return Ok(LiveRoomPage {
                rooms: matches,
                has_more: false,
            });
        }
        match self.fetch_room_detail(query, None).await {
            Ok(room) => Ok(LiveRoomPage {
                rooms: vec![room],
                has_more: false,
            }),
            Err(PrismError::NotFound(_)) => Ok(LiveRoomPage {
                rooms: Vec::new(),
                has_more: false,
            }),
            Err(e) => Err(e),
        }
    }

    pub async fn fetch_room_detail(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<RoomSnapshot> {
        let studio = self.fetch_studio(room_id).await?;
        Ok(studio_to_snapshot(&studio))
    }

    pub async fn fetch_play_resolution(
        &self,
        room_id: &str,
        _quality_id: Option<&str>,
        _cookie: Option<&str>,
    ) -> PrismResult<PlayResolution> {
        let studio = self.fetch_studio(room_id).await?;
        match studio.access {
            BigoAccess::LoginRequired => {
                return Err(PrismError::NeedsLogin(format!(
                    "bigo {}: needLogin",
                    studio.site_id
                )));
            }
            BigoAccess::Password => {
                return Err(PrismError::StreamUnavailable(format!(
                    "bigo {}: password room",
                    studio.site_id
                )));
            }
            BigoAccess::Paid => {
                return Err(PrismError::StreamUnavailable(format!(
                    "bigo {}: paid show",
                    studio.site_id
                )));
            }
            BigoAccess::Public => {}
        }
        if studio.alive != Some(true) {
            return Err(PrismError::StreamUnavailable(format!(
                "bigo {}: offline",
                studio.site_id
            )));
        }
        let hls = studio.hls.ok_or_else(|| {
            if studio.complete {
                PrismError::StreamUnavailable(format!(
                    "bigo {}: live without hls_src",
                    studio.site_id
                ))
            } else {
                PrismError::StreamUnavailable(format!(
                    "bigo {}: studio answer incomplete (no hls_src)",
                    studio.site_id
                ))
            }
        })?;
        let line_id = hls.host_str().unwrap_or("bigo").to_string();
        Ok(PlayResolution {
            platform_id: "bigo".to_string(),
            room_id: studio.site_id,
            applied_quality_id: "live".to_string(),
            qualities: vec![PlayQuality {
                id: "live".to_string(),
                label: "直播自动".to_string(),
                sort_order: 100,
                codec: None,
            }],
            lines: vec![PlayLine {
                line_id,
                url: hls.to_string(),
                format: StreamFormat::Hls,
                codec: None,
                headers: media_headers(),
                expires_at_ms: None,
            }],
        })
    }

    pub async fn fetch_danmaku_endpoint(
        &self,
        room_id: &str,
        _cookie: Option<&str>,
    ) -> PrismResult<DanmakuEndpoint> {
        let site_id = BigoSite.parse_room_id(room_id)?;
        let (owner_id, bid, resolved_site_id) = match self.fetch_studio(&site_id).await {
            Ok(studio) => {
                let bid = studio.broadcast_id.ok_or_else(|| {
                    PrismError::StreamUnavailable(format!(
                        "bigo `{}` is offline or has no broadcast roomId",
                        studio.site_id
                    ))
                })?;
                (studio.owner_id.max(0) as u64, bid, studio.site_id)
            }
            Err(studio_err) => {
                // When sec.bigo.sg/v1/webjs/status withholds a studio token, fall back to
                // public directory metadata (owner_id + broadcast_room_id) if the room is listed.
                let rooms = match self.fetch_directory_all().await {
                    Ok(r) => r,
                    Err(_) => return Err(studio_err),
                };
                let matched = rooms
                    .into_iter()
                    .find(|r| r.room_id.eq_ignore_ascii_case(&site_id))
                    .ok_or(studio_err)?;
                let owner = matched
                    .metadata
                    .get("owner_id")
                    .and_then(|s| s.parse::<u64>().ok())
                    .filter(|&v| v > 0)
                    .ok_or_else(|| PrismError::Parse {
                        platform: "bigo".to_string(),
                        message: format!("bigo `{site_id}` directory entry missing owner_id"),
                    })?;
                let bid = matched
                    .metadata
                    .get("broadcast_room_id")
                    .cloned()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| PrismError::Parse {
                        platform: "bigo".to_string(),
                        message: format!(
                            "bigo `{site_id}` directory entry missing broadcast_room_id"
                        ),
                    })?;
                (owner, bid, matched.room_id)
            }
        };
        let mut h = BTreeMap::new();
        h.insert("origin".to_string(), BIGO_WEB_ORIGIN.to_string());
        h.insert("user-agent".to_string(), BIGO_UA.to_string());
        Ok(DanmakuEndpoint {
            platform_id: "bigo".to_string(),
            room_id: bid,
            urls: vec!["wss://wss.bigolive.tv/live/official/web".to_string()],
            token: String::new(),
            uid: owner_id,
            buvid: resolved_site_id,
            headers: h,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bigo_urls_and_rejects_reserved_paths() {
        let site = BigoSite;
        assert_eq!(
            site.try_parse_url("https://www.bigo.tv/414439909"),
            Some("414439909".to_string())
        );
        assert_eq!(
            site.try_parse_url("https://bigo.tv/en/qashia305#top"),
            Some("qashia305".to_string())
        );
        assert_eq!(site.try_parse_url("https://www.bigo.tv/login"), None);
        assert_eq!(site.try_parse_url("https://www.bigo.tv/search"), None);
    }

    #[test]
    fn builds_salted_token_data_and_roundtrips_hls_protection() {
        let salt = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let data =
            build_token_data("1700000000", &salt, "0123456789abcdef0123456789abcdef").unwrap();
        let decoded = BASE64.decode(data).unwrap();
        assert_eq!(&decoded[..8], b"Salted__");
        assert_eq!(&decoded[8..16], &salt);
        assert!(decoded.len() > 32);

        let seed =
            bigo_hls_protection_seed("#EXTM3U\n#EXT-X-BIGO-WEB-PROTECTION:VERSION=1,SEED=42\n")
                .unwrap();
        assert_eq!(seed, Some(42));
        assert_eq!(bigo_hls_protection_seed("#EXTM3U\n").unwrap(), None);

        let mut seg = vec![0x47u8; BIGO_HLS_PREFIX_BYTES];
        let orig = seg.clone();
        bigo_hls_transform_prefix(&mut seg, 42).unwrap();
        assert_ne!(seg, orig);
        bigo_hls_transform_prefix(&mut seg, 42).unwrap();
        assert_eq!(seg, orig);
    }

    #[test]
    fn parses_studio_states_and_restrictions() {
        let ok = r#"{"code":0,"data":{"uid":1234,"clientBigoId":"qashia305","needLogin":false,"passRoom":false,"isPaidShow":"0","alive":1,"roomId":"7232856282170115001","nick_name":"Q","roomTopic":"Music","hls_src":"https://cdn.bigo.test/live.m3u8"}}"#;
        let s = parse_studio(ok, "qashia305").unwrap();
        assert_eq!(s.site_id, "qashia305");
        assert_eq!(s.alive, Some(true));
        assert!(s.hls.is_some());

        let unknown = r#"{"code":0,"data":{"uid":null,"clientBigoId":null}}"#;
        assert!(matches!(
            parse_studio(unknown, "ghost"),
            Err(PrismError::NotFound(_))
        ));
    }
}
