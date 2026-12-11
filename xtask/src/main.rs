//! `cargo xtask <cmd>`, dev orchestration for the Telmoni CLI.

#![forbid(unsafe_code)]

mod dist;

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

/// The gate's builds and tests: a warning fails them.
const DENY_WARNINGS: &[(&str, &str)] = &[("RUSTFLAGS", "-D warnings")];

#[derive(Parser)]
#[command(
    name = "xtask",
    version,
    about = "Dev orchestration for the Telmoni CLI",
    arg_required_else_help = true
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Host-safe gate: fmt · toolchain = `rust-version` · clippy `-D warnings` ·
    /// build · test · docs · cargo-deny.
    Ci,
    /// Package the release under `dist/`.
    Dist {
        /// The target triple to build for, else this host's.
        #[arg(long)]
        target: Option<String>,
    },
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Ci => ci(),
        Cmd::Dist { target } => dist::dist(target.as_deref()),
    }
}

/// The host-safe gate. `--locked` on every step that resolves dependencies;
/// fmt alone takes no such flag.
fn ci() -> Result<()> {
    cargo(&["fmt", "--all", "--check"])?;
    toolchain_msrv_agree(&repo_root())?;
    cargo(&[
        "clippy",
        "--workspace",
        "--all-targets",
        "--locked",
        "--",
        "-D",
        "warnings",
    ])?;
    cargo_env(&["build", "--workspace", "--locked"], DENY_WARNINGS)?;
    cargo_env(&["test", "--workspace", "--locked"], DENY_WARNINGS)?;
    cargo_env(
        &["test", "--release", "--locked", "--test", "cli_tests"],
        DENY_WARNINGS,
    )?;
    cargo_env(
        &["doc", "--no-deps", "--workspace", "--locked"],
        &[("RUSTDOCFLAGS", "-D warnings")],
    )?;
    cargo(&["deny", "--locked", "check"])?;
    println!("✓ ci: gate passed");
    Ok(())
}

/// The absolute path to the repository root.
pub(crate) fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap_or_else(|| std::process::exit(1))
        .to_path_buf()
}

pub(crate) fn target_dir() -> PathBuf {
    repo_root().join("target")
}

pub(crate) fn cargo(args: &[&str]) -> Result<()> {
    cargo_env(args, &[])
}

pub(crate) fn cargo_env(args: &[&str], envs: &[(&str, &str)]) -> Result<()> {
    let mut cmd = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string()));
    cmd.args(args).current_dir(repo_root());
    for (k, v) in envs {
        cmd.env(k, v);
    }

    let mut print = vec!["cargo"];
    print.extend(args.iter().copied());
    println!("$ {}", print.join(" "));

    let status = cmd.status().context("running cargo")?;
    if !status.success() {
        bail!("`cargo {}` exited with {}", args.join(" "), status);
    }
    Ok(())
}

fn toolchain_msrv_agree(root: &Path) -> Result<()> {
    // The first quoted value on a line naming `key` in `file`.
    let quoted = |file: &str, key: &str| -> Result<String> {
        std::fs::read_to_string(root.join(file))?
            .lines()
            .find(|l| l.contains(key) && l.contains('"'))
            .and_then(|l| l.split('"').nth(1))
            .map(String::from)
            .with_context(|| format!("no {key} in {file}"))
    };
    let manifest_msrv = quoted("Cargo.toml", "rust-version")?;
    let toolchain_ch = quoted("rust-toolchain.toml", "channel")?;
    if manifest_msrv != toolchain_ch {
        bail!("rust-version \"{manifest_msrv}\" != toolchain \"{toolchain_ch}\"");
    }
    Ok(())
}
