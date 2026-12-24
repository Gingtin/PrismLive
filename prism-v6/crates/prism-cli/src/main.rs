use std::fs;
use std::io::Read;
use std::process::ExitCode;

use prism_core::SiteRegistry;
use prism_core_types::ContentFilterPolicy;
use prism_iptv::{filter_channels, parse_m3u};
use prism_store::{import_v5_follows_json, PrismStore};

fn print_usage() {
    eprintln!(
        "PrismLive v6 Headless CLI\n\
         \n\
         Usage:\n\
           prism-cli status\n\
           prism-cli spaces [--private] [--tv]\n\
           prism-cli resolve <url-or-platform:room_id>\n\
           prism-cli room <url-or-platform:room_id> [--db <path>]\n\
           prism-cli play <url-or-platform:room_id> [--quality <id>] [--hold <secs>] [--db <path>]\n\
           prism-cli popular <platform> [--page <n>] [--private]\n\
           prism-cli search <platform> <keyword> [--private]\n\
           prism-cli danmaku <url-or-platform:room_id> [--secs <n>] [--db <path>]\n\
           prism-cli auth spec <platform>\n\
           prism-cli auth list [--db <path>]\n\
           prism-cli auth set <platform> [--profile <name>] [--db <path>]  (reads PRISM_COOKIE or stdin)\n\
           prism-cli auth import-cookies <platform> <cookies.txt> [--domain <d>] [--profile <name>] [--db <path>]\n\
           prism-cli auth delete <platform> [--profile <name>] [--db <path>]\n\
           prism-cli plugin verify <manifest.json> <script.js> [--allow-unsigned] [--pubkey <hex>] [--private] [--tv]\n\
           prism-cli plugin test <manifest.json> <script.js> <room_id> [--allow-unsigned] [--pubkey <hex>] [--private] [--tv]\n\
           prism-cli parse-m3u <path> [--private] [--tv]\n\
           prism-cli import-v5 <json-path> [db-path]\n\
         \n\
         Env:\n\
           PRISM_DB          Default SQLite vault database path\n\
           PRISM_MASTER_KEY  64-hex-char (32-byte) key from OS keystore/DPAPI\n\
           PRISM_COOKIE      Optional one-shot Cookie header override"
    );
}

fn parse_filter_flags(flags: &[String]) -> (ContentFilterPolicy, bool) {
    let mut policy = ContentFilterPolicy::default();
    let mut is_tv_mode = false;
    for flag in flags {
        match flag.as_str() {
            "--private" => policy.allow_nsfw = true,
            "--tv" => is_tv_mode = true,
            "--unlock-tv" => policy.tv_safe_lock = false,
            _ => {}
        }
    }
    (policy, is_tv_mode)
}

fn flag_value<'a>(flags: &'a [String], name: &str) -> Option<&'a str> {
    let mut iter = flags.iter();
    while let Some(arg) = iter.next() {
        if arg == name {
            return iter.next().map(String::as_str);
        }
    }
    None
}

fn env_cookie() -> Option<String> {
    std::env::var("PRISM_COOKIE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn configure_vault(flags: &[String], required: bool) -> Result<(), String> {
    let db_path = flag_value(flags, "--db")
        .map(ToString::to_string)
        .or_else(|| {
            std::env::var("PRISM_DB")
                .ok()
                .filter(|s| !s.trim().is_empty())
        });
    let key_hex = std::env::var("PRISM_MASTER_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty());
    match (db_path, key_hex) {
        (Some(db), Some(key)) => {
            prism_ffi::auth_configure_vault(&db, &key).map_err(|e| e.to_string())
        }
        (None, _) | (_, None) if !required => Ok(()),
        _ => Err("set --db <path> (or PRISM_DB) and PRISM_MASTER_KEY (64 hex chars)".to_string()),
    }
}

fn cmd_status() -> Result<(), String> {
    let ver = prism_ffi::init_core().map_err(|e| format!("init error: {e}"))?;
    let registry = SiteRegistry::with_builtin_tier1();
    let platforms: Vec<serde_json::Value> = registry
        .list_platforms()
        .into_iter()
        .map(|(id, name)| serde_json::json!({ "id": id, "name": name }))
        .collect();

    let payload = serde_json::json!({
        "core_version": ver,
        "platforms": platforms,
    });
    let pretty = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
    println!("{pretty}");
    Ok(())
}

fn cmd_spaces(flags: &[String]) -> Result<(), String> {
    let (policy, is_tv_mode) = parse_filter_flags(flags);
    let store = PrismStore::open_in_memory().map_err(|e| e.to_string())?;
    let spaces = store
        .list_spaces(&policy, is_tv_mode)
        .map_err(|e| e.to_string())?;

    let payload = serde_json::json!({
        "private_mode": policy.allow_nsfw,
        "tv_mode": is_tv_mode,
        "tv_safe_lock": policy.tv_safe_lock,
        "count": spaces.len(),
        "spaces": spaces,
    });
    let pretty = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
    println!("{pretty}");
    Ok(())
}

fn cmd_resolve(input: &str) -> Result<(), String> {
    let registry = SiteRegistry::with_builtin_tier1();
    let resolved = registry.resolve_input(input).map_err(|e| e.to_string())?;
    let pretty = serde_json::to_string_pretty(&resolved).map_err(|e| e.to_string())?;
    println!("{pretty}");
    Ok(())
}

fn cmd_parse_m3u(path: &str, flags: &[String]) -> Result<(), String> {
    let content = fs::read_to_string(path).map_err(|e| format!("failed to read `{path}`: {e}"))?;
    let (policy, is_tv_mode) = parse_filter_flags(flags);
    let parsed = parse_m3u(&content);
    let visible = filter_channels(parsed.clone(), &policy, is_tv_mode);

    let payload = serde_json::json!({
        "total_parsed": parsed.len(),
        "visible_after_filter": visible.len(),
        "private_mode": policy.allow_nsfw,
        "tv_mode": is_tv_mode,
        "channels": visible,
    });
    let pretty = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
    println!("{pretty}");
    Ok(())
}

fn cmd_import_v5(json_path: &str, db_path: Option<&str>) -> Result<(), String> {
    let content =
        fs::read_to_string(json_path).map_err(|e| format!("failed to read `{json_path}`: {e}"))?;
    let store = match db_path {
        Some(path) => PrismStore::open(path).map_err(|e| e.to_string())?,
        None => PrismStore::open_in_memory().map_err(|e| e.to_string())?,
    };
    let report = import_v5_follows_json(&store, &content).map_err(|e| e.to_string())?;
    let payload = serde_json::json!({
        "database": db_path.unwrap_or(":memory:"),
        "imported": report.imported,
        "skipped": report.skipped,
    });
    let pretty = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
    println!("{pretty}");
    Ok(())
}

fn cmd_room(input: &str, flags: &[String]) -> Result<(), String> {
    configure_vault(flags, false)?;
    let target = SiteRegistry::with_builtin_tier1()
        .resolve_input(input)
        .map_err(|e| e.to_string())?;
    let ck = env_cookie();
    let snap = prism_ffi::fetch_room_detail(&target.platform_id, &target.room_id, ck.as_deref())
        .map_err(|e| e.to_string())?;
    let pretty = serde_json::to_string_pretty(&snap).map_err(|e| e.to_string())?;
    println!("{pretty}");
    Ok(())
}

fn cmd_play(input: &str, flags: &[String]) -> Result<(), String> {
    configure_vault(flags, false)?;
    let target = SiteRegistry::with_builtin_tier1()
        .resolve_input(input)
        .map_err(|e| e.to_string())?;
    let quality_id = flag_value(flags, "--quality");
    let hold_secs = flag_value(flags, "--hold")
        .and_then(|s| s.parse::<u64>().ok())
        .map(|s| s.clamp(1, 300));
    let ck = env_cookie();
    if let Some(secs) = hold_secs {
        let lease = prism_ffi::stream_session_open(
            &target.platform_id,
            &target.room_id,
            quality_id,
            ck.as_deref(),
        )
        .map_err(|e| e.to_string())?;
        let pretty = serde_json::to_string_pretty(&lease).map_err(|e| e.to_string())?;
        println!("{pretty}");
        std::thread::sleep(std::time::Duration::from_secs(secs));
        if let Some(hid) = lease.handle_id {
            let alive = prism_ffi::stream_session_is_alive(hid).unwrap_or(false);
            let err = prism_ffi::stream_session_last_error(hid).ok().flatten();
            eprintln!("keepalive after {secs}s: alive={alive} err={err:?}");
            let _ = prism_ffi::stream_session_close(hid);
        }
        return Ok(());
    }
    let res = prism_ffi::fetch_play_resolution(
        &target.platform_id,
        &target.room_id,
        quality_id,
        ck.as_deref(),
    )
    .map_err(|e| e.to_string())?;
    let pretty = serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?;
    println!("{pretty}");
    Ok(())
}

fn cmd_popular(platform: &str, flags: &[String]) -> Result<(), String> {
    let page = flag_value(flags, "--page")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(1);
    let include_private = flags.iter().any(|f| f == "--private");
    let res = prism_ffi::fetch_popular_with_policy(platform, page, 20, include_private)
        .map_err(|e| e.to_string())?;
    let pretty = serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?;
    println!("{pretty}");
    Ok(())
}

fn cmd_search(platform: &str, keyword: &str, flags: &[String]) -> Result<(), String> {
    let include_private = flags.iter().any(|f| f == "--private");
    let res = prism_ffi::search_rooms_with_policy(platform, keyword, 1, include_private)
        .map_err(|e| e.to_string())?;
    let pretty = serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?;
    println!("{pretty}");
    Ok(())
}

fn cmd_danmaku(input: &str, flags: &[String]) -> Result<(), String> {
    configure_vault(flags, false)?;
    let target = SiteRegistry::with_builtin_tier1()
        .resolve_input(input)
        .map_err(|e| e.to_string())?;
    let secs = flag_value(flags, "--secs")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(10)
        .clamp(1, 300);
    let ck = env_cookie();
    let sid = prism_ffi::danmaku_connect_live(
        &target.platform_id,
        &target.room_id,
        ck.as_deref(),
        512,
        128,
        256,
    )
    .map_err(|e| e.to_string())?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while std::time::Instant::now() < deadline {
        let batch = prism_ffi::danmaku_session_drain_frame(sid, 32).map_err(|e| e.to_string())?;
        for ev in batch {
            println!("[{}] {}: {}", ev.platform_label(), ev.sender, ev.text);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let stats = prism_ffi::danmaku_session_stats(sid).map_err(|e| e.to_string())?;
    if let Ok(Some(last_err)) = prism_ffi::danmaku_session_last_error(sid) {
        eprintln!("danmaku warning: {last_err}");
    }
    let _ = prism_ffi::danmaku_session_close(sid);
    let pretty = serde_json::to_string_pretty(&stats).map_err(|e| e.to_string())?;
    println!("{pretty}");
    Ok(())
}

fn cmd_auth(args: &[String]) -> Result<(), String> {
    let sub = args.first().map(String::as_str).unwrap_or("");
    match sub {
        "spec" => {
            let platform = args
                .get(1)
                .ok_or_else(|| "missing <platform> argument".to_string())?;
            let spec = prism_ffi::auth_login_spec(platform)
                .ok_or_else(|| format!("no WebView login spec registered for `{platform}`"))?;
            let pretty = serde_json::to_string_pretty(&spec).map_err(|e| e.to_string())?;
            println!("{pretty}");
            Ok(())
        }
        "list" => {
            configure_vault(&args[1..], true)?;
            let sessions = prism_ffi::auth_list_sessions().map_err(|e| e.to_string())?;
            let pretty = serde_json::to_string_pretty(&sessions).map_err(|e| e.to_string())?;
            println!("{pretty}");
            Ok(())
        }
        "set" => {
            let platform = args
                .get(1)
                .ok_or_else(|| "missing <platform> argument".to_string())?;
            let flags = &args[2..];
            configure_vault(flags, true)?;
            let profile = flag_value(flags, "--profile");
            let cookie = match env_cookie() {
                Some(ck) => ck,
                None => {
                    let mut buf = String::new();
                    std::io::stdin()
                        .read_to_string(&mut buf)
                        .map_err(|e| format!("failed reading cookie from stdin: {e}"))?;
                    buf.trim().to_string()
                }
            };
            prism_ffi::auth_set_cookie(platform, profile, &cookie).map_err(|e| e.to_string())?;
            println!(
                "{}",
                serde_json::json!({
                    "platform_id": platform.trim().to_ascii_lowercase(),
                    "profile_id": profile.unwrap_or("default"),
                    "status": "valid"
                })
            );
            Ok(())
        }
        "import-cookies" => {
            let platform = args
                .get(1)
                .ok_or_else(|| "missing <platform> argument".to_string())?;
            let path = args
                .get(2)
                .ok_or_else(|| "missing <cookies.txt> argument".to_string())?;
            let flags = &args[3..];
            configure_vault(flags, true)?;
            let profile = flag_value(flags, "--profile");
            let domain = flag_value(flags, "--domain");
            let content =
                fs::read_to_string(path).map_err(|e| format!("failed to read `{path}`: {e}"))?;
            let count =
                prism_ffi::auth_import_netscape_cookies(platform, profile, &content, domain)
                    .map_err(|e| e.to_string())?;
            println!(
                "{}",
                serde_json::json!({
                    "platform_id": platform.trim().to_ascii_lowercase(),
                    "profile_id": profile.unwrap_or("default"),
                    "imported_count": count,
                    "status": "valid"
                })
            );
            Ok(())
        }
        "delete" => {
            let platform = args
                .get(1)
                .ok_or_else(|| "missing <platform> argument".to_string())?;
            let flags = &args[2..];
            configure_vault(flags, true)?;
            let profile = flag_value(flags, "--profile");
            let deleted =
                prism_ffi::auth_delete_session(platform, profile).map_err(|e| e.to_string())?;
            println!(
                "{}",
                serde_json::json!({
                    "platform_id": platform.trim().to_ascii_lowercase(),
                    "profile_id": profile.unwrap_or("default"),
                    "deleted": deleted
                })
            );
            Ok(())
        }
        other => Err(format!(
            "unknown auth subcommand `{other}` (expected spec|list|set|import-cookies|delete)"
        )),
    }
}

fn collect_flag_values(flags: &[String], name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut iter = flags.iter();
    while let Some(arg) = iter.next() {
        if arg == name {
            if let Some(val) = iter.next() {
                out.push(val.clone());
            }
        }
    }
    out
}

fn cmd_plugin(args: &[String]) -> Result<(), String> {
    let sub = args.first().map(String::as_str).unwrap_or("");
    match sub {
        "verify" => {
            let manifest_path = args
                .get(1)
                .ok_or_else(|| "missing <manifest.json> argument".to_string())?;
            let script_path = args
                .get(2)
                .ok_or_else(|| "missing <script.js> argument".to_string())?;
            let flags = &args[3..];
            let manifest_json = fs::read_to_string(manifest_path)
                .map_err(|e| format!("failed to read `{manifest_path}`: {e}"))?;
            let script_bytes = fs::read(script_path)
                .map_err(|e| format!("failed to read `{script_path}`: {e}"))?;
            let (policy, is_tv_mode) = parse_filter_flags(flags);
            let allow_unsigned = flags.iter().any(|f| f == "--allow-unsigned");
            let pubkeys = collect_flag_values(flags, "--pubkey");
            let verified = prism_ffi::verify_plugin_manifest_json(
                &manifest_json,
                &script_bytes,
                pubkeys,
                allow_unsigned,
                &policy,
                is_tv_mode,
            )
            .map_err(|e| e.to_string())?;
            let payload = serde_json::json!({
                "verified": true,
                "locally_unsigned": verified.signature_hex.trim().is_empty(),
                "manifest": verified,
            });
            let pretty = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
            println!("{pretty}");
            Ok(())
        }
        "test" => {
            let manifest_path = args
                .get(1)
                .ok_or_else(|| "missing <manifest.json> argument".to_string())?;
            let script_path = args
                .get(2)
                .ok_or_else(|| "missing <script.js> argument".to_string())?;
            let room_id = args
                .get(3)
                .ok_or_else(|| "missing <room_id> argument".to_string())?;
            let flags = &args[4..];
            let manifest_json = fs::read_to_string(manifest_path)
                .map_err(|e| format!("failed to read `{manifest_path}`: {e}"))?;
            let script_bytes = fs::read(script_path)
                .map_err(|e| format!("failed to read `{script_path}`: {e}"))?;
            let (policy, is_tv_mode) = parse_filter_flags(flags);
            let allow_unsigned = flags.iter().any(|f| f == "--allow-unsigned");
            let pubkeys = collect_flag_values(flags, "--pubkey");
            let raw = prism_ffi::plugin_probe_json(
                &manifest_json,
                &script_bytes,
                room_id,
                pubkeys,
                allow_unsigned,
                &policy,
                is_tv_mode,
            )
            .map_err(|e| e.to_string())?;
            let parsed: serde_json::Value =
                serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let pretty = serde_json::to_string_pretty(&parsed).map_err(|e| e.to_string())?;
            println!("{pretty}");
            Ok(())
        }
        other => Err(format!(
            "unknown plugin subcommand `{other}` (expected verify|test)"
        )),
    }
}

trait EventLabel {
    fn platform_label(&self) -> &'static str;
}

impl EventLabel for prism_core_types::DanmakuEvent {
    fn platform_label(&self) -> &'static str {
        match self.kind {
            prism_core_types::DanmakuKind::Chat => "CHAT",
            prism_core_types::DanmakuKind::Highlight => "HL",
            prism_core_types::DanmakuKind::SuperChat => "SC",
            prism_core_types::DanmakuKind::Gift => "GIFT",
            prism_core_types::DanmakuKind::System => "SYS",
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return cmd_status();
    };

    match cmd {
        "status" => cmd_status(),
        "spaces" => cmd_spaces(&args[1..]),
        "resolve" => {
            let input = args
                .get(1)
                .ok_or_else(|| "missing <url-or-platform:room_id> argument".to_string())?;
            cmd_resolve(input)
        }
        "room" => {
            let input = args
                .get(1)
                .ok_or_else(|| "missing <url-or-platform:room_id> argument".to_string())?;
            cmd_room(input, &args[2..])
        }
        "play" => {
            let input = args
                .get(1)
                .ok_or_else(|| "missing <url-or-platform:room_id> argument".to_string())?;
            cmd_play(input, &args[2..])
        }
        "popular" => {
            let platform = args
                .get(1)
                .ok_or_else(|| "missing <platform> argument".to_string())?;
            cmd_popular(platform, &args[2..])
        }
        "search" => {
            let platform = args
                .get(1)
                .ok_or_else(|| "missing <platform> argument".to_string())?;
            let keyword = args
                .get(2)
                .ok_or_else(|| "missing <keyword> argument".to_string())?;
            cmd_search(platform, keyword, &args[3..])
        }
        "danmaku" => {
            let input = args
                .get(1)
                .ok_or_else(|| "missing <url-or-platform:room_id> argument".to_string())?;
            cmd_danmaku(input, &args[2..])
        }
        "auth" => cmd_auth(&args[1..]),
        "plugin" => cmd_plugin(&args[1..]),
        "parse-m3u" => {
            let path = args
                .get(1)
                .ok_or_else(|| "missing <path> argument for parse-m3u".to_string())?;
            cmd_parse_m3u(path, &args[2..])
        }
        "import-v5" => {
            let json_path = args
                .get(1)
                .ok_or_else(|| "missing <json-path> argument for import-v5".to_string())?;
            let db_path = args.get(2).map(String::as_str);
            cmd_import_v5(json_path, db_path)
        }
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        other => Err(format!("unknown subcommand `{other}` (try `--help`)")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
