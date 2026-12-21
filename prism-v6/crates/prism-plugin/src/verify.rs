//! Ed25519 signature verification, SHA-256 script integrity, and NSFW/TV-safe gating for plugins.

use ed25519_dalek::{Signature, VerifyingKey};
use prism_core_types::{
    ContentDomain, ContentFilterPolicy, ContentRating, PrismError, PrismResult,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub domains: Vec<ContentDomain>,
    #[serde(default)]
    pub content_rating: ContentRating,
    /// Hostnames this plugin is permitted to query (enforced alongside SSRF DNS guard).
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    pub script_sha256_hex: String,
    pub signature_hex: String,
}

#[derive(Debug, Clone)]
pub struct VerifiedPlugin {
    pub manifest: PluginManifest,
    pub script_source: String,
    pub is_locally_unsigned: bool,
}

#[derive(Debug, Clone, Default)]
pub struct PluginVerifyOptions {
    /// Trusted Ed25519 public keys (32-byte hex encoded).
    pub trusted_pubkeys_hex: Vec<String>,
    /// Explicitly allow unsigned local developer/private-test plugins (default: `false`).
    pub allow_unsigned_local_dev: bool,
}

/// Computes the lowercase hex SHA-256 digest of a plugin script payload.
pub fn compute_script_sha256_hex(script_bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(script_bytes);
    hex::encode(hasher.finalize())
}

/// Canonical signing payload binding manifest metadata, content rating, host allowlist,
/// and script hash together so any modification invalidates the Ed25519 signature.
pub fn canonical_signing_message(manifest: &PluginManifest) -> Vec<u8> {
    let mut sorted_hosts = manifest.allowed_hosts.clone();
    sorted_hosts.sort();
    let rating_tag = match manifest.content_rating {
        ContentRating::General => "general",
        ContentRating::Mature => "mature",
        ContentRating::Nsfw => "nsfw",
    };
    format!(
        "prism-plugin-v1|id={}|ver={}|rating={}|hosts={}|sha256={}",
        manifest.id.trim(),
        manifest.version.trim(),
        rating_tag,
        sorted_hosts.join(","),
        manifest.script_sha256_hex.trim().to_ascii_lowercase()
    )
    .into_bytes()
}

/// Verifies a plugin bundle against content policy, SHA-256 integrity, and Ed25519 signature.
pub fn verify_plugin_bundle(
    manifest: PluginManifest,
    script_bytes: &[u8],
    options: &PluginVerifyOptions,
    filter_policy: &ContentFilterPolicy,
    is_tv_mode: bool,
) -> PrismResult<VerifiedPlugin> {
    if manifest.id.trim().is_empty() || manifest.version.trim().is_empty() {
        return Err(PrismError::InvalidArgument(
            "plugin manifest requires non-empty `id` and `version`".to_string(),
        ));
    }

    // 1. Enforce NSFW & TV-safe lock policy before loading any script
    if !filter_policy.allows(manifest.content_rating, is_tv_mode) {
        return Err(PrismError::SecurityPolicy(format!(
            "plugin `{}` blocked by content filter policy (rating={:?}, tv_mode={is_tv_mode})",
            manifest.id, manifest.content_rating
        )));
    }

    // 2. Verify SHA-256 script digest
    let actual_sha = compute_script_sha256_hex(script_bytes);
    if !actual_sha.eq_ignore_ascii_case(manifest.script_sha256_hex.trim()) {
        return Err(PrismError::SecurityPolicy(format!(
            "plugin `{}` script SHA-256 mismatch",
            manifest.id
        )));
    }

    // 3. Verify Ed25519 signature (unless explicitly allowed as unsigned local dev plugin)
    let sig_hex = manifest.signature_hex.trim();
    let is_locally_unsigned = if sig_hex.is_empty() {
        if options.allow_unsigned_local_dev {
            true
        } else {
            return Err(PrismError::SecurityPolicy(format!(
                "plugin `{}` is unsigned and local unsigned mode is disabled",
                manifest.id
            )));
        }
    } else {
        let sig_bytes = hex::decode(sig_hex).map_err(|e| {
            PrismError::SecurityPolicy(format!("invalid hex signature for `{}`: {e}", manifest.id))
        })?;
        let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| {
            PrismError::SecurityPolicy(format!(
                "invalid Ed25519 signature length for `{}`",
                manifest.id
            ))
        })?;
        let signature = Signature::from_bytes(&sig_arr);
        let msg = canonical_signing_message(&manifest);

        let mut verified = false;
        for pk_hex in &options.trusted_pubkeys_hex {
            let Ok(pk_bytes) = hex::decode(pk_hex.trim()) else {
                continue;
            };
            let Ok(pk_arr) = <[u8; 32]>::try_from(pk_bytes) else {
                continue;
            };
            let Ok(vk) = VerifyingKey::from_bytes(&pk_arr) else {
                continue;
            };
            if vk.verify_strict(&msg, &signature).is_ok() {
                verified = true;
                break;
            }
        }

        if !verified {
            return Err(PrismError::SecurityPolicy(format!(
                "plugin `{}` failed Ed25519 signature verification",
                manifest.id
            )));
        }
        false
    };

    let script_source = String::from_utf8(script_bytes.to_vec()).map_err(|e| {
        PrismError::InvalidArgument(format!("plugin `{}` script is not UTF-8: {e}", manifest.id))
    })?;

    Ok(VerifiedPlugin {
        manifest,
        script_source,
        is_locally_unsigned,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn sign_manifest(
        mut manifest: PluginManifest,
        script: &[u8],
        key: &SigningKey,
    ) -> PluginManifest {
        manifest.script_sha256_hex = compute_script_sha256_hex(script);
        let msg = canonical_signing_message(&manifest);
        let sig = key.sign(&msg);
        manifest.signature_hex = hex::encode(sig.to_bytes());
        manifest
    }

    #[test]
    fn verifies_valid_ed25519_plugin_and_rejects_tampering() {
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let pubkey_hex = hex::encode(signing_key.verifying_key().to_bytes());
        let script = b"export function resolve(url) { return url; }";

        let manifest = sign_manifest(
            PluginManifest {
                id: "community.travel.cam".to_string(),
                name: "Scenic Cams".to_string(),
                version: "1.0.0".to_string(),
                author: "PrismCommunity".to_string(),
                domains: vec![ContentDomain::TravelOutdoor],
                content_rating: ContentRating::General,
                allowed_hosts: vec!["cams.example.com".to_string()],
                script_sha256_hex: String::new(),
                signature_hex: String::new(),
            },
            script,
            &signing_key,
        );

        let opts = PluginVerifyOptions {
            trusted_pubkeys_hex: vec![pubkey_hex],
            allow_unsigned_local_dev: false,
        };
        let policy = ContentFilterPolicy::default();

        let verified =
            verify_plugin_bundle(manifest.clone(), script, &opts, &policy, false).unwrap();
        assert!(!verified.is_locally_unsigned);

        // Tampering with script must fail SHA-256 check
        assert!(
            verify_plugin_bundle(manifest.clone(), b"tampered", &opts, &policy, false).is_err()
        );

        // Tampering with allowed_hosts must fail Ed25519 check
        let mut tampered_manifest = manifest;
        tampered_manifest
            .allowed_hosts
            .push("evil.example.net".to_string());
        assert!(verify_plugin_bundle(tampered_manifest, script, &opts, &policy, false).is_err());
    }

    #[test]
    fn enforces_nsfw_opt_in_and_tv_safe_lock_on_external_plugins() {
        let script = b"// private test adapter";
        let manifest = PluginManifest {
            id: "local.private.test".to_string(),
            name: "Private Test".to_string(),
            version: "0.1.0".to_string(),
            author: "Self".to_string(),
            domains: vec![ContentDomain::Custom("private".to_string())],
            content_rating: ContentRating::Nsfw,
            allowed_hosts: vec!["private.example.test".to_string()],
            script_sha256_hex: compute_script_sha256_hex(script),
            signature_hex: String::new(),
        };
        let opts = PluginVerifyOptions {
            trusted_pubkeys_hex: vec![],
            allow_unsigned_local_dev: true,
        };

        // Default policy blocks NSFW
        let default_policy = ContentFilterPolicy::default();
        assert!(
            verify_plugin_bundle(manifest.clone(), script, &opts, &default_policy, false).is_err()
        );

        // Opt-in policy allows NSFW on desktop/mobile, still blocks on TV when tv_safe_lock=true
        let opt_in_policy = ContentFilterPolicy {
            allow_mature: true,
            allow_nsfw: true,
            blur_nsfw_thumbnails: true,
            tv_safe_lock: true,
        };
        assert!(
            verify_plugin_bundle(manifest.clone(), script, &opts, &opt_in_policy, false).is_ok()
        );
        assert!(verify_plugin_bundle(manifest, script, &opts, &opt_in_policy, true).is_err());
    }

    #[test]
    fn rejects_malformed_hex_wrong_lengths_and_non_utf8_scripts() {
        let script = b"export const ok = true;";
        let base_manifest = PluginManifest {
            id: "bad.sig.test".to_string(),
            name: "Bad Sig".to_string(),
            version: "1.0.0".to_string(),
            author: "Test".to_string(),
            domains: vec![ContentDomain::TalkPodcast],
            content_rating: ContentRating::General,
            allowed_hosts: vec!["api.example.com".to_string()],
            script_sha256_hex: compute_script_sha256_hex(script),
            signature_hex: "not-valid-hex!!".to_string(),
        };
        let opts = PluginVerifyOptions {
            trusted_pubkeys_hex: vec!["shortkey".to_string(), "zz".repeat(32)],
            allow_unsigned_local_dev: false,
        };
        let policy = ContentFilterPolicy::default();

        // 1. Invalid hex signature
        assert!(
            verify_plugin_bundle(base_manifest.clone(), script, &opts, &policy, false).is_err()
        );

        // 2. Valid hex but wrong length (32 bytes instead of 64)
        let mut wrong_len = base_manifest.clone();
        wrong_len.signature_hex = "aa".repeat(32);
        assert!(verify_plugin_bundle(wrong_len, script, &opts, &policy, false).is_err());

        // 3. Valid 64-byte hex signature but no matching trusted key
        let mut wrong_sig = base_manifest;
        wrong_sig.signature_hex = "bb".repeat(64);
        assert!(verify_plugin_bundle(wrong_sig, script, &opts, &policy, false).is_err());

        // 4. Non-UTF-8 binary script payload rejected cleanly
        let raw_bin: &[u8] = &[0xFF, 0xFE, 0x00, 0x80];
        let bin_manifest = PluginManifest {
            id: "dev.nonutf8".to_string(),
            name: "Binary".to_string(),
            version: "0.1.0".to_string(),
            author: "Dev".to_string(),
            domains: vec![],
            content_rating: ContentRating::General,
            allowed_hosts: vec![],
            script_sha256_hex: compute_script_sha256_hex(raw_bin),
            signature_hex: String::new(),
        };
        let dev_opts = PluginVerifyOptions {
            trusted_pubkeys_hex: vec![],
            allow_unsigned_local_dev: true,
        };
        assert!(verify_plugin_bundle(bin_manifest, raw_bin, &dev_opts, &policy, false).is_err());
    }
}
