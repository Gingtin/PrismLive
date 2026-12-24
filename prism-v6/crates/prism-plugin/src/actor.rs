//! Dedicated single-OS-thread plugin host actor (ADR-005).
//! Isolates script runtime state from Tokio async worker threads to prevent Send/Sync deadlocks.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use prism_core_types::{PrismError, PrismResult};

use crate::verify::{PluginManifest, VerifiedPlugin};

enum ActorCmd {
    Register {
        plugin: Box<VerifiedPlugin>,
        reply: Sender<PrismResult<()>>,
    },
    List {
        reply: Sender<Vec<PluginManifest>>,
    },
    CheckHost {
        plugin_id: String,
        host: String,
        reply: Sender<bool>,
    },
    Shutdown,
}

fn normalize_host(raw: &str) -> Option<String> {
    let normalized = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    if normalized.is_empty()
        || normalized.starts_with('.')
        || normalized.contains("..")
        || normalized.chars().any(char::is_whitespace)
    {
        return None;
    }
    Some(normalized)
}

pub(crate) fn host_matches_allowlist(target: &str, allowed_pattern: &str) -> bool {
    let Some(target) = normalize_host(target) else {
        return false;
    };
    let Some(allowed_h) = normalize_host(allowed_pattern) else {
        return false;
    };
    if target == allowed_h {
        return true;
    }
    target.len() > allowed_h.len() + 1 && target.ends_with(&format!(".{allowed_h}"))
}

pub struct PluginHostActor {
    tx: Sender<ActorCmd>,
    timeout: Duration,
    handle: Option<JoinHandle<()>>,
}

impl PluginHostActor {
    pub fn spawn(timeout: Duration) -> PrismResult<Self> {
        let (tx, rx) = mpsc::channel::<ActorCmd>();
        let handle = thread::Builder::new()
            .name("prism-plugin-actor".to_string())
            .spawn(move || Self::event_loop(rx))
            .map_err(|e| {
                PrismError::InvalidArgument(format!("failed to spawn plugin actor: {e}"))
            })?;

        Ok(Self {
            tx,
            timeout,
            handle: Some(handle),
        })
    }

    fn event_loop(rx: Receiver<ActorCmd>) {
        let mut loaded: HashMap<String, VerifiedPlugin> = HashMap::new();
        while let Ok(cmd) = rx.recv() {
            match cmd {
                ActorCmd::Register { plugin, reply } => {
                    loaded.insert(plugin.manifest.id.clone(), *plugin);
                    let _ = reply.send(Ok(()));
                }
                ActorCmd::List { reply } => {
                    let list = loaded.values().map(|p| p.manifest.clone()).collect();
                    let _ = reply.send(list);
                }
                ActorCmd::CheckHost {
                    plugin_id,
                    host,
                    reply,
                } => {
                    let allowed = loaded
                        .get(&plugin_id)
                        .map(|p| {
                            p.manifest
                                .allowed_hosts
                                .iter()
                                .any(|h| host_matches_allowlist(&host, h))
                        })
                        .unwrap_or(false);
                    let _ = reply.send(allowed);
                }
                ActorCmd::Shutdown => break,
            }
        }
    }

    pub fn register(&self, plugin: VerifiedPlugin) -> PrismResult<()> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(ActorCmd::Register {
                plugin: Box::new(plugin),
                reply: reply_tx,
            })
            .map_err(|_| PrismError::InvalidArgument("plugin actor channel closed".to_string()))?;
        reply_rx
            .recv_timeout(self.timeout)
            .map_err(|_| PrismError::Network("plugin actor register timed out".to_string()))?
    }

    pub fn list_loaded(&self) -> PrismResult<Vec<PluginManifest>> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(ActorCmd::List { reply: reply_tx })
            .map_err(|_| PrismError::InvalidArgument("plugin actor channel closed".to_string()))?;
        reply_rx
            .recv_timeout(self.timeout)
            .map_err(|_| PrismError::Network("plugin actor list timed out".to_string()))
    }

    pub fn is_host_allowed(&self, plugin_id: &str, host: &str) -> PrismResult<bool> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(ActorCmd::CheckHost {
                plugin_id: plugin_id.to_string(),
                host: host.to_string(),
                reply: reply_tx,
            })
            .map_err(|_| PrismError::InvalidArgument("plugin actor channel closed".to_string()))?;
        reply_rx
            .recv_timeout(self.timeout)
            .map_err(|_| PrismError::Network("plugin actor host check timed out".to_string()))
    }
}

impl Drop for PluginHostActor {
    fn drop(&mut self) {
        let _ = self.tx.send(ActorCmd::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verify::{compute_script_sha256_hex, verify_plugin_bundle, PluginVerifyOptions};
    use prism_core_types::{ContentDomain, ContentFilterPolicy, ContentRating};
    use std::sync::Arc;

    #[test]
    fn registers_verified_plugin_and_enforces_host_allowlist() {
        let script = b"export const id = 'demo';";
        let manifest = PluginManifest {
            id: "dev.demo".to_string(),
            name: "Demo".to_string(),
            version: "0.1.0".to_string(),
            author: "Dev".to_string(),
            domains: vec![ContentDomain::MusicPerformance],
            content_rating: ContentRating::General,
            allowed_hosts: vec!["api.music.example".to_string(), "".to_string()],
            auth_spec: None,
            script_sha256_hex: compute_script_sha256_hex(script),
            signature_hex: String::new(),
        };
        let verified = verify_plugin_bundle(
            manifest,
            script,
            &PluginVerifyOptions {
                trusted_pubkeys_hex: vec![],
                allow_unsigned_local_dev: true,
            },
            &ContentFilterPolicy::default(),
            false,
        )
        .unwrap();

        let actor = Arc::new(PluginHostActor::spawn(Duration::from_secs(2)).unwrap());
        actor.register(verified).unwrap();
        assert_eq!(actor.list_loaded().unwrap().len(), 1);
        assert!(actor
            .is_host_allowed("dev.demo", "api.music.example")
            .unwrap());
        assert!(actor
            .is_host_allowed("dev.demo", "API.MUSIC.EXAMPLE.")
            .unwrap());
        assert!(actor
            .is_host_allowed("dev.demo", "cdn.api.music.example")
            .unwrap());

        // Adversarial bypass attempts must all be rejected
        assert!(!actor
            .is_host_allowed("dev.demo", "evil-api.music.example")
            .unwrap());
        assert!(!actor
            .is_host_allowed("dev.demo", ".api.music.example")
            .unwrap());
        assert!(!actor.is_host_allowed("dev.demo", "").unwrap());
        assert!(!actor
            .is_host_allowed("dev.demo", "evil.example.org")
            .unwrap());

        // 8 concurrent threads querying the single-OS-thread actor safely
        let mut threads = Vec::new();
        for _ in 0..8 {
            let a = Arc::clone(&actor);
            threads.push(std::thread::spawn(move || {
                for _ in 0..25 {
                    assert!(a
                        .is_host_allowed("dev.demo", "cdn.api.music.example")
                        .unwrap());
                    assert!(!a
                        .is_host_allowed("dev.demo", "evil-api.music.example")
                        .unwrap());
                }
            }));
        }
        for t in threads {
            t.join().unwrap();
        }
    }
}
