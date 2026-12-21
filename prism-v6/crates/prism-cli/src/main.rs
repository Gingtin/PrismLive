use std::fs;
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
           prism-cli spaces [--nsfw] [--tv]\n\
           prism-cli resolve <url-or-platform:room_id>\n\
           prism-cli parse-m3u <path> [--nsfw] [--tv]\n\
           prism-cli import-v5 <json-path> [db-path]"
    );
}

fn parse_filter_flags(flags: &[String]) -> (ContentFilterPolicy, bool) {
    let mut policy = ContentFilterPolicy::default();
    let mut is_tv_mode = false;
    for flag in flags {
        match flag.as_str() {
            "--nsfw" => policy.allow_nsfw = true,
            "--tv" => is_tv_mode = true,
            "--unlock-tv" => policy.tv_safe_lock = false,
            _ => {}
        }
    }
    (policy, is_tv_mode)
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
        "tier1_platforms": platforms,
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
        "allow_nsfw": policy.allow_nsfw,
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
        "allow_nsfw": policy.allow_nsfw,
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
