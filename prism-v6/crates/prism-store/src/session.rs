//! Encrypted session management on top of [`EncryptedSqliteVault`], designed to be fed
//! by visible Android WebView / Windows WebView2 logins or scoped Netscape `cookies.txt` imports.
//! Never returns plaintext cookies in metadata listings and blocks plaintext `http://`/`ws://`
//! or cross-domain cookie leakage.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use prism_core_types::{
    AccountSessionMeta, CredentialStatus, CredentialVault, PrismError, PrismResult,
};
use url::Url;

use crate::db::PrismStore;
use crate::vault::EncryptedSqliteVault;

pub const DEFAULT_PROFILE: &str = "default";
pub const MAX_COOKIE_HEADER_BYTES: usize = 16 * 1024;
const APP_SECRET_PREFIX: &str = "app_secret:";

fn app_secret_key(raw: &str) -> PrismResult<String> {
    let k = raw.trim();
    if k.is_empty()
        || k.len() > 64
        || !k
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(PrismError::InvalidArgument(
            "app secret key must be 1..=64 ASCII alphanumeric, `_`, or `-` chars".to_string(),
        ));
    }
    Ok(format!("{APP_SECRET_PREFIX}{k}"))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn now_secs() -> i64 {
    now_ms() / 1000
}

fn is_valid_segment(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

pub fn account_key(platform_id: &str, profile_id: Option<&str>) -> PrismResult<String> {
    let plat = platform_id.trim().to_ascii_lowercase();
    let prof = profile_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_PROFILE)
        .to_ascii_lowercase();
    if !is_valid_segment(&plat) || !is_valid_segment(&prof) {
        return Err(PrismError::InvalidArgument(
            "invalid platform_id or profile_id for session vault".to_string(),
        ));
    }
    Ok(format!("{plat}:{prof}"))
}

fn parse_status(raw: &str) -> CredentialStatus {
    match raw {
        "valid" => CredentialStatus::Valid,
        "expiring_soon" => CredentialStatus::ExpiringSoon,
        "expired" => CredentialStatus::Expired,
        _ => CredentialStatus::Missing,
    }
}

/// Validates and normalizes a raw `Cookie` header value (rejecting CR/LF/NUL injection
/// and oversized headers).
pub fn sanitize_cookie_header(raw: &str) -> PrismResult<String> {
    let trimmed = raw.trim();
    let without_prefix = if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("cookie:") {
        trimmed[7..].trim()
    } else {
        trimmed
    };
    if without_prefix.is_empty() {
        return Err(PrismError::InvalidArgument(
            "cookie header must not be empty".to_string(),
        ));
    }
    if without_prefix.len() > MAX_COOKIE_HEADER_BYTES {
        return Err(PrismError::InvalidArgument(format!(
            "cookie header exceeds {MAX_COOKIE_HEADER_BYTES} bytes"
        )));
    }
    if without_prefix
        .bytes()
        .any(|b| b == b'\r' || b == b'\n' || b == 0)
    {
        return Err(PrismError::InvalidArgument(
            "cookie header contains control characters".to_string(),
        ));
    }
    let mut pairs = Vec::new();
    for part in without_prefix.split(';') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let Some((name, val)) = p.split_once('=') else {
            return Err(PrismError::InvalidArgument(
                "cookie entry must be name=value".to_string(),
            ));
        };
        let n = name.trim();
        if n.is_empty() {
            return Err(PrismError::InvalidArgument(
                "cookie name must not be empty".to_string(),
            ));
        }
        pairs.push(format!("{n}={}", val.trim()));
    }
    if pairs.is_empty() {
        return Err(PrismError::InvalidArgument(
            "cookie header contains no valid name=value pairs".to_string(),
        ));
    }
    Ok(pairs.join("; "))
}

/// Strict domain suffix check preventing spoofed domains like `evil-example.com`.
pub fn host_matches_domain(host: &str, allowed_domain: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let d = allowed_domain
        .trim()
        .trim_start_matches('.')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if h.is_empty() || d.is_empty() {
        return false;
    }
    h == d || h.ends_with(&format!(".{d}"))
}

/// Ensures cookies are only ever attached to HTTPS/WSS URLs matching an allowed domain.
pub fn url_allows_cookie_for_domains(raw_url: &str, allowed_domains: &[String]) -> bool {
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    if !matches!(parsed.scheme(), "https" | "wss") {
        return false;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    allowed_domains.iter().any(|d| host_matches_domain(host, d))
}

/// Parses a Netscape `cookies.txt` export strictly scoped to `allowed_domains`.
/// Returns `(cookie_header, count)`. Expired cookies and non-matching domains are skipped.
pub fn parse_netscape_cookies(
    content: &str,
    allowed_domains: &[String],
    now_unix_secs: i64,
) -> PrismResult<(String, usize)> {
    if allowed_domains.is_empty() {
        return Err(PrismError::InvalidArgument(
            "at least one allowed domain is required to import cookies".to_string(),
        ));
    }
    let mut jar = BTreeMap::<String, String>::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let effective = if let Some(rest) = trimmed.strip_prefix("#HttpOnly_") {
            rest
        } else if trimmed.starts_with('#') {
            continue;
        } else {
            trimmed
        };
        let cols: Vec<&str> = effective.split('\t').collect();
        if cols.len() < 7 {
            continue;
        }
        let domain = cols[0].trim();
        if !allowed_domains
            .iter()
            .any(|allowed| host_matches_domain(domain.trim_start_matches('.'), allowed))
        {
            continue;
        }
        if let Ok(expiry) = cols[4].trim().parse::<i64>() {
            if expiry > 0 && expiry <= now_unix_secs {
                continue;
            }
        }
        let name = cols[5].trim();
        let value = cols[6].trim();
        if name.is_empty()
            || name.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
            || value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
        {
            continue;
        }
        jar.insert(name.to_string(), value.to_string());
    }
    if jar.is_empty() {
        return Err(PrismError::InvalidArgument(
            "no active cookies matched the target domain".to_string(),
        ));
    }
    let count = jar.len();
    let header = jar
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ");
    let sanitized = sanitize_cookie_header(&header)?;
    Ok((sanitized, count))
}

pub struct SessionManager {
    store: Arc<PrismStore>,
    vault: Arc<EncryptedSqliteVault>,
}

impl SessionManager {
    pub fn open_with_key(path: &str, master_key: [u8; 32]) -> PrismResult<Self> {
        let store = Arc::new(PrismStore::open(path)?);
        let vault = Arc::new(EncryptedSqliteVault::new(Arc::clone(&store), master_key));
        Ok(Self { store, vault })
    }

    pub fn from_store(store: Arc<PrismStore>, master_key: [u8; 32]) -> Self {
        let vault = Arc::new(EncryptedSqliteVault::new(Arc::clone(&store), master_key));
        Self { store, vault }
    }

    pub fn set_cookie(
        &self,
        platform_id: &str,
        profile_id: Option<&str>,
        raw_cookie: &str,
    ) -> PrismResult<()> {
        let key = account_key(platform_id, profile_id)?;
        let sanitized = sanitize_cookie_header(raw_cookie)?;
        self.vault.set_secret(&key, &sanitized)
    }

    pub fn import_netscape_cookies(
        &self,
        platform_id: &str,
        profile_id: Option<&str>,
        content: &str,
        allowed_domains: &[String],
    ) -> PrismResult<usize> {
        let key = account_key(platform_id, profile_id)?;
        let (header, count) = parse_netscape_cookies(content, allowed_domains, now_secs())?;
        self.vault.set_secret(&key, &header)?;
        Ok(count)
    }

    pub fn status_of(
        &self,
        platform_id: &str,
        profile_id: Option<&str>,
    ) -> PrismResult<CredentialStatus> {
        let key = account_key(platform_id, profile_id)?;
        Ok(match self.store.get_encrypted_credential_status(&key)? {
            Some((status, _)) => parse_status(&status),
            None => CredentialStatus::Missing,
        })
    }

    /// Returns the decrypted cookie only when the session is present and not marked `expired`.
    pub fn get_cookie(
        &self,
        platform_id: &str,
        profile_id: Option<&str>,
    ) -> PrismResult<Option<String>> {
        let key = account_key(platform_id, profile_id)?;
        match self.store.get_encrypted_credential_status(&key)? {
            Some((status, _)) if parse_status(&status) != CredentialStatus::Expired => {
                self.vault.get_secret(&key)
            }
            _ => Ok(None),
        }
    }

    /// Returns the decrypted cookie only for HTTPS/WSS URLs matching `allowed_domains`.
    pub fn get_cookie_for_url(
        &self,
        platform_id: &str,
        profile_id: Option<&str>,
        raw_url: &str,
        allowed_domains: &[String],
    ) -> PrismResult<Option<String>> {
        if !url_allows_cookie_for_domains(raw_url, allowed_domains) {
            return Ok(None);
        }
        self.get_cookie(platform_id, profile_id)
    }

    /// Marks an existing session `expired` so UI prompts visible WebView re-login.
    pub fn mark_expired(&self, platform_id: &str, profile_id: Option<&str>) -> PrismResult<bool> {
        let key = account_key(platform_id, profile_id)?;
        self.store
            .update_credential_status(&key, "expired", now_ms())
    }

    pub fn delete_session(&self, platform_id: &str, profile_id: Option<&str>) -> PrismResult<bool> {
        let key = account_key(platform_id, profile_id)?;
        let existed = self.store.get_encrypted_credential_status(&key)?.is_some();
        self.vault.delete_secret(&key)?;
        Ok(existed)
    }

    /// Lists session metadata ONLY (zero plaintext cookie values ever leave the vault here).
    pub fn list_sessions(&self) -> PrismResult<Vec<AccountSessionMeta>> {
        let rows = self.store.list_credential_metadata()?;
        let mut out = Vec::with_capacity(rows.len());
        for (key, status, updated_at_ms) in rows {
            if key.starts_with(APP_SECRET_PREFIX) {
                continue;
            }
            let (platform_id, profile_id) = key
                .split_once(':')
                .map(|(p, prof)| (p.to_string(), prof.to_string()))
                .unwrap_or_else(|| (key.clone(), DEFAULT_PROFILE.to_string()));
            out.push(AccountSessionMeta {
                account_key: key,
                platform_id,
                profile_id,
                status: parse_status(&status),
                updated_at_ms,
            });
        }
        Ok(out)
    }

    /// Stores an encrypted app secret (e.g., BYOK API key) isolated under `app_secret:`.
    /// Passing an empty/whitespace value deletes the secret cleanly.
    pub fn set_app_secret(&self, key: &str, value: &str) -> PrismResult<()> {
        let scoped = app_secret_key(key)?;
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return self.vault.delete_secret(&scoped);
        }
        if trimmed.len() > 4096 {
            return Err(PrismError::InvalidArgument(
                "app secret exceeds 4096 bytes".to_string(),
            ));
        }
        self.vault.set_secret(&scoped, trimmed)
    }

    /// Decrypts an app secret previously stored via [`Self::set_app_secret`].
    pub fn get_app_secret(&self, key: &str) -> PrismResult<Option<String>> {
        let scoped = app_secret_key(key)?;
        self.vault.get_secret(&scoped)
    }

    /// Removes an encrypted app secret and reports whether an entry existed.
    pub fn delete_app_secret(&self, key: &str) -> PrismResult<bool> {
        let scoped = app_secret_key(key)?;
        let existed = self
            .store
            .get_encrypted_credential_status(&scoped)?
            .is_some();
        self.vault.delete_secret(&scoped)?;
        Ok(existed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_cookie_and_blocks_injection_and_plain_http() {
        assert_eq!(
            sanitize_cookie_header("Cookie: a=1; b=2").unwrap(),
            "a=1; b=2"
        );
        assert!(sanitize_cookie_header("a=1\r\nX-Injected: yes").is_err());
        assert!(sanitize_cookie_header("").is_err());

        let domains = vec!["example.com".to_string()];
        assert!(host_matches_domain("live.example.com", "example.com"));
        assert!(!host_matches_domain("evil-example.com", "example.com"));
        assert!(url_allows_cookie_for_domains(
            "https://live.example.com/room",
            &domains
        ));
        assert!(url_allows_cookie_for_domains(
            "wss://chat.example.com/ws",
            &domains
        ));
        assert!(!url_allows_cookie_for_domains(
            "http://live.example.com/room",
            &domains
        ));
        assert!(!url_allows_cookie_for_domains(
            "ws://chat.example.com/ws",
            &domains
        ));
        assert!(!url_allows_cookie_for_domains(
            "https://evil-example.com/room",
            &domains
        ));
    }

    #[test]
    fn imports_netscape_cookies_and_tracks_expired_sessions_without_leaking_values() {
        let store = Arc::new(PrismStore::open_in_memory().unwrap());
        let mgr = SessionManager::from_store(store, [0x42u8; 32]);
        let txt = "\
# Netscape HTTP Cookie File
#HttpOnly_.example.com\tTRUE\t/\tTRUE\t0\tsession_id\tabc123
sub.example.com\tFALSE\t/\tTRUE\t4102444800\tpref\tdark
.example.com\tTRUE\t/\tTRUE\t1000\told_tok\texpired
evil-example.com\tTRUE\t/\tTRUE\t0\tspoof\tno
";
        let domains = vec!["example.com".to_string()];
        let count = mgr
            .import_netscape_cookies("demo", None, txt, &domains)
            .unwrap();
        assert_eq!(count, 2);

        let ck = mgr
            .get_cookie_for_url("demo", None, "https://live.example.com/1", &domains)
            .unwrap()
            .unwrap();
        assert!(ck.contains("session_id=abc123"));
        assert!(ck.contains("pref=dark"));
        assert!(!ck.contains("old_tok"));
        assert!(!ck.contains("spoof"));

        // Plain HTTP never receives cookies.
        assert!(mgr
            .get_cookie_for_url("demo", None, "http://live.example.com/1", &domains)
            .unwrap()
            .is_none());

        // Metadata listing never exposes secrets.
        let list = mgr.list_sessions().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].status, CredentialStatus::Valid);
        let debug_str = format!("{list:?}");
        assert!(!debug_str.contains("abc123"));

        // Marking expired suppresses auto-injection while preserving metadata for UI re-login.
        assert!(mgr.mark_expired("demo", None).unwrap());
        assert_eq!(
            mgr.status_of("demo", None).unwrap(),
            CredentialStatus::Expired
        );
        assert!(mgr.get_cookie("demo", None).unwrap().is_none());

        assert!(mgr.delete_session("demo", None).unwrap());
        assert_eq!(
            mgr.status_of("demo", None).unwrap(),
            CredentialStatus::Missing
        );
    }
}
