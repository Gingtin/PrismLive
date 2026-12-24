//! Signed hot-updatable plugin manifest, Ed25519 verification, isolated actor host,
//! and declarative HTTP rule executor.

pub mod actor;
pub mod executor;
pub mod js_runtime;
pub mod verify;

pub use actor::PluginHostActor;
pub use executor::{
    execute_play_qualities, execute_room_info, parse_declarative_rules, DeclarativeHttpStep,
    DeclarativePluginRules,
};
pub use js_runtime::{JsPluginLimits, JsPluginRuntime};
pub use verify::{
    canonical_signing_message, compute_script_sha256_hex, verify_plugin_bundle, PluginManifest,
    PluginVerifyOptions, VerifiedPlugin,
};
