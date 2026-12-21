//! Signed hot-updatable plugin manifest, Ed25519 verification, and isolated actor host.

pub mod actor;
pub mod verify;

pub use actor::PluginHostActor;
pub use verify::{
    canonical_signing_message, compute_script_sha256_hex, verify_plugin_bundle, PluginManifest,
    PluginVerifyOptions, VerifiedPlugin,
};
