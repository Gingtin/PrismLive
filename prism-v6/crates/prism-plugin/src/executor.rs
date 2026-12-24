//! Declarative HTTP rule executor for verified plugins.
//! Enforces BOTH the plugin's `allowed_hosts` via [`PluginHostActor`] AND
//! `StealthTlsClient`'s outbound SSRF policy before issuing any network request.

use std::collections::{BTreeMap, HashMap};

use prism_core_types::{
    AspectProfile, ContentDomain, ContentRating, PlayLine, PlayQuality, PlayResolution, PrismError,
    PrismResult, RoomSnapshot, StreamFormat,
};
use prism_net::tls_client::{NetworkMode, StealthTlsClient};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use crate::actor::PluginHostActor;

fn default_method() -> String {
    "GET".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeclarativeHttpStep {
    pub url_template: String,
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub title_path: Option<String>,
    #[serde(default)]
    pub creator_path: Option<String>,
    #[serde(default)]
    pub live_path: Option<String>,
    #[serde(default)]
    pub stream_url_path: Option<String>,
    #[serde(default)]
    pub quality_label: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeclarativePluginRules {
    #[serde(default)]
    pub room_info: Option<DeclarativeHttpStep>,
    #[serde(default)]
    pub play_qualities: Option<DeclarativeHttpStep>,
}

/// Parses declarative HTTP rules from a verified plugin's script payload.
/// Accepts either raw JSON or a script carrying a `/*PRISM_RULES*/{...}` / `// PRISM_RULES:{...}` section.
pub fn parse_declarative_rules(script_source: &str) -> PrismResult<DeclarativePluginRules> {
    let trimmed = script_source.trim();
    let json_slice = if trimmed.starts_with('{') {
        trimmed
    } else if let Some(idx) = trimmed.find("/*PRISM_RULES*/") {
        trimmed[idx + "/*PRISM_RULES*/".len()..].trim()
    } else if let Some(idx) = trimmed.find("// PRISM_RULES:") {
        trimmed[idx + "// PRISM_RULES:".len()..].trim()
    } else {
        return Err(PrismError::Plugin(
            "plugin script contains no declarative PRISM_RULES definition".to_string(),
        ));
    };
    serde_json::from_str(json_slice)
        .map_err(|e| PrismError::Plugin(format!("invalid declarative plugin rules JSON: {e}")))
}

fn extract_json_path<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = root;
    for seg in path.split('.') {
        let key = seg.trim();
        if key.is_empty() {
            continue;
        }
        if let Ok(idx) = key.parse::<usize>() {
            current = current.get(idx)?;
        } else {
            current = current.get(key)?;
        }
    }
    Some(current)
}

fn render_url_and_check_allowlist(
    plugin_id: &str,
    step: &DeclarativeHttpStep,
    room_id: &str,
    actor: &PluginHostActor,
) -> PrismResult<String> {
    let safe_room_id: String = room_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .collect();
    if safe_room_id.is_empty() {
        return Err(PrismError::InvalidArgument(
            "plugin room_id must contain safe identifier characters".to_string(),
        ));
    }
    let url = step.url_template.replace("{room_id}", &safe_room_id);
    let parsed = Url::parse(&url)
        .map_err(|e| PrismError::Plugin(format!("invalid plugin target URL: {e}")))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| PrismError::Plugin("plugin target URL missing host".to_string()))?;
    if !actor.is_host_allowed(plugin_id, host)? {
        return Err(PrismError::SecurityPolicy(format!(
            "plugin `{plugin_id}` blocked from accessing unallowed host `{host}`"
        )));
    }
    Ok(url)
}

async fn run_step_json(
    plugin_id: &str,
    step: &DeclarativeHttpStep,
    room_id: &str,
    actor: &PluginHostActor,
    http: &StealthTlsClient,
) -> PrismResult<Value> {
    let url = render_url_and_check_allowlist(plugin_id, step, room_id, actor)?;
    let method = Method::from_bytes(step.method.trim().to_ascii_uppercase().as_bytes())
        .map_err(|_| PrismError::Plugin(format!("unsupported HTTP method `{}`", step.method)))?;
    let resp = http
        .send_request_full(
            method,
            &url,
            &step.headers,
            None,
            plugin_id,
            NetworkMode::Direct,
        )
        .await?;
    if resp.status >= 400 {
        return Err(PrismError::Plugin(format!(
            "plugin `{plugin_id}` upstream returned HTTP {}",
            resp.status
        )));
    }
    serde_json::from_slice(&resp.body)
        .map_err(|e| PrismError::Plugin(format!("plugin `{plugin_id}` invalid JSON response: {e}")))
}

/// Executes a plugin's declarative `room_info` rule under host-allowlist + SSRF protection.
pub async fn execute_room_info(
    plugin_id: &str,
    rules: &DeclarativePluginRules,
    room_id: &str,
    actor: &PluginHostActor,
    http: &StealthTlsClient,
) -> PrismResult<RoomSnapshot> {
    let step = rules.room_info.as_ref().ok_or_else(|| {
        PrismError::Plugin(format!("plugin `{plugin_id}` defines no room_info rule"))
    })?;
    let json = run_step_json(plugin_id, step, room_id, actor, http).await?;
    let title = step
        .title_path
        .as_deref()
        .and_then(|p| extract_json_path(&json, p))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let creator_name = step
        .creator_path
        .as_deref()
        .and_then(|p| extract_json_path(&json, p))
        .and_then(Value::as_str)
        .unwrap_or(room_id)
        .to_string();
    let is_live = step
        .live_path
        .as_deref()
        .and_then(|p| extract_json_path(&json, p))
        .and_then(|v| v.as_bool().or_else(|| v.as_i64().map(|n| n == 1)))
        .unwrap_or(false);

    Ok(RoomSnapshot {
        platform_id: plugin_id.to_string(),
        room_id: room_id.to_string(),
        title,
        creator_name,
        cover_url: None,
        is_live,
        domain: ContentDomain::Custom(plugin_id.to_string()),
        aspect: AspectProfile::Auto,
        language: None,
        content_rating: ContentRating::General,
        tags: vec![],
        metadata: BTreeMap::new(),
    })
}

/// Executes a plugin's declarative `play_qualities` rule under host-allowlist + SSRF protection.
pub async fn execute_play_qualities(
    plugin_id: &str,
    rules: &DeclarativePluginRules,
    room_id: &str,
    actor: &PluginHostActor,
    http: &StealthTlsClient,
) -> PrismResult<PlayResolution> {
    let step = rules.play_qualities.as_ref().ok_or_else(|| {
        PrismError::Plugin(format!(
            "plugin `{plugin_id}` defines no play_qualities rule"
        ))
    })?;
    let json = run_step_json(plugin_id, step, room_id, actor, http).await?;
    let stream_url = step
        .stream_url_path
        .as_deref()
        .and_then(|p| extract_json_path(&json, p))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .ok_or_else(|| {
            PrismError::Plugin(format!(
                "plugin `{plugin_id}` response did not yield a valid stream URL"
            ))
        })?
        .to_string();

    let format = if stream_url.to_ascii_lowercase().contains(".flv") {
        StreamFormat::Flv
    } else if stream_url.to_ascii_lowercase().contains(".m3u8") {
        StreamFormat::Hls
    } else {
        StreamFormat::Other
    };
    let label = step
        .quality_label
        .clone()
        .unwrap_or_else(|| "原画".to_string());
    let headers: BTreeMap<String, String> = step
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    Ok(PlayResolution {
        platform_id: plugin_id.to_string(),
        room_id: room_id.to_string(),
        applied_quality_id: "default".to_string(),
        qualities: vec![PlayQuality {
            id: "default".to_string(),
            label,
            sort_order: 100,
            codec: None,
        }],
        lines: vec![PlayLine {
            line_id: "plugin|default".to_string(),
            url: stream_url,
            format,
            codec: None,
            headers,
            expires_at_ms: None,
        }],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verify::{
        compute_script_sha256_hex, verify_plugin_bundle, PluginManifest, PluginVerifyOptions,
    };
    use prism_core_types::ContentFilterPolicy;
    use prism_net::ssrf::OutboundPolicy;
    use prism_net::tls_client::ProxyConfig;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn declarative_plugin_executes_allowed_host_and_blocks_disallowed_or_ssrf() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await.unwrap();
                let body = r#"{"data":{"room":{"title":"Declarative Live","host":"CreatorA","live":true},"streams":[{"url":"https://cdn.example.org/live.m3u8"}]}}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let script = format!(
            r#"// PRISM_RULES:{{"room_info":{{"url_template":"http://127.0.0.1:{port}/room/{{room_id}}","title_path":"data.room.title","creator_path":"data.room.host","live_path":"data.room.live"}},"play_qualities":{{"url_template":"http://127.0.0.1:{port}/play/{{room_id}}","stream_url_path":"data.streams.0.url","quality_label":"1080P"}}}}"#
        );
        let manifest = PluginManifest {
            id: "dev.decl".to_string(),
            name: "Declarative Test".to_string(),
            version: "1.0.0".to_string(),
            author: "Test".to_string(),
            domains: vec![ContentDomain::TalkPodcast],
            content_rating: ContentRating::General,
            allowed_hosts: vec!["127.0.0.1".to_string()],
            auth_spec: None,
            script_sha256_hex: compute_script_sha256_hex(script.as_bytes()),
            signature_hex: String::new(),
        };
        let verified = verify_plugin_bundle(
            manifest,
            script.as_bytes(),
            &PluginVerifyOptions {
                trusted_pubkeys_hex: vec![],
                allow_unsigned_local_dev: true,
            },
            &ContentFilterPolicy::default(),
            false,
        )
        .unwrap();
        let rules = parse_declarative_rules(&verified.script_source).unwrap();
        let actor = PluginHostActor::spawn(Duration::from_secs(2)).unwrap();
        actor.register(verified).unwrap();

        // 1. StrictSsrf client blocks loopback even though plugin manifest listed 127.0.0.1.
        let strict_http = StealthTlsClient::new(ProxyConfig::default()).unwrap();
        let err = execute_room_info("dev.decl", &rules, "abc123", &actor, &strict_http)
            .await
            .unwrap_err();
        assert!(matches!(err, PrismError::SecurityPolicy(_)));

        // 2. AllowLoopback client succeeds on allowed host.
        let loopback_http = StealthTlsClient::new(ProxyConfig {
            outbound_policy: OutboundPolicy::AllowLoopback,
            ..ProxyConfig::default()
        })
        .unwrap();
        let snap = execute_room_info("dev.decl", &rules, "abc123", &actor, &loopback_http)
            .await
            .unwrap();
        assert!(snap.is_live);
        assert_eq!(snap.title, "Declarative Live");
        assert_eq!(snap.creator_name, "CreatorA");

        let play = execute_play_qualities("dev.decl", &rules, "abc123", &actor, &loopback_http)
            .await
            .unwrap();
        assert_eq!(play.lines[0].format, StreamFormat::Hls);
        assert_eq!(play.lines[0].url, "https://cdn.example.org/live.m3u8");

        // 3. Disallowed host rejected by PluginHostActor before HTTP.
        let mut evil_rules = rules;
        if let Some(ref mut step) = evil_rules.room_info {
            step.url_template = "https://evil.example.net/steal/{room_id}".to_string();
        }
        let err = execute_room_info("dev.decl", &evil_rules, "abc123", &actor, &loopback_http)
            .await
            .unwrap_err();
        assert!(matches!(err, PrismError::SecurityPolicy(_)));

        srv.await.unwrap();
    }
}
