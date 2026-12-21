use std::env;
use std::process::{Command, ExitCode};

fn run(cmd: &str, args: &[&str]) -> bool {
    println!("==> Running: {cmd} {}", args.join(" "));
    match Command::new(cmd).args(args).status() {
        Ok(status) => status.success(),
        Err(err) => {
            eprintln!("Failed to execute `{cmd}`: {err}");
            false
        }
    }
}

fn main() -> ExitCode {
    let task = env::args().nth(1).unwrap_or_else(|| "check".to_string());
    match task.as_str() {
        "check" => {
            let steps: [(&str, &[&str]); 3] = [
                ("cargo", &["fmt", "--all", "--", "--check"]),
                (
                    "cargo",
                    &[
                        "clippy",
                        "--workspace",
                        "--all-targets",
                        "--",
                        "-D",
                        "warnings",
                    ],
                ),
                ("cargo", &["test", "--workspace"]),
            ];
            for (cmd, args) in steps {
                if !run(cmd, args) {
                    eprintln!("xtask check failed at: {cmd} {}", args.join(" "));
                    return ExitCode::FAILURE;
                }
            }
            println!("xtask check: ALL GATES PASSED");
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("Unknown xtask `{other}`. Supported: check");
            ExitCode::FAILURE
        }
    }
}
