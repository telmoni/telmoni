//! Project tasks: `cargo xtask <task>`. Run `cargo xtask` for the list.

mod record;

use std::{
    env,
    process::{Command, ExitCode},
};

const HELP: &str = "\
cargo xtask <task>

  check                      cargo fmt, clippy, tests, cargo-deny
  record DIR COMMAND [ARGS]  run an agent, and write down all that passes between it and
                             whoever started it: a new file in DIR each time
";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args[..] {
        ["check"] => check(),
        ["record", dir, command, ref args @ ..] => record::record(dir, command, args),
        [] | ["-h" | "--help" | "help"] => {
            print!("{HELP}");
            Ok(())
        }
        _ => Err(format!("unknown task `{}`\n\n{HELP}", args.join(" "))),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("xtask: {message}");
            ExitCode::FAILURE
        }
    }
}

/// The gate: formatting, clippy with warnings denied, every test and
/// cargo-deny, which CI installs.
fn check() -> Result<(), String> {
    cargo("fmt --all --check")?;
    cargo("clippy --locked --workspace --all-targets -- -D warnings")?;
    cargo("test --locked --workspace")?;
    if Command::new("cargo-deny").arg("--version").output().is_ok() {
        cargo("deny --all-features check")
    } else {
        eprintln!("xtask: skipping cargo-deny (not installed)");
        Ok(())
    }
}

fn cargo(args: &str) -> Result<(), String> {
    println!("$ cargo {args}");
    let status = Command::new("cargo")
        .args(args.split(' '))
        .status()
        .map_err(|e| format!("could not run cargo: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("`cargo {args}` failed ({status})"))
    }
}
