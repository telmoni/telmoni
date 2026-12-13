use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::{confined, executable_in, inside, json, shown, strings};
use crate::storage::io_step;
use crate::text;

/// npm accepts local files and remote URLs as install specs; the registry names a package.
pub(super) fn package_name(spec: &str) -> Option<&str> {
    let scoped = spec.strip_prefix('@');
    let body = scoped.unwrap_or(spec);
    let (name, version) = body
        .split_once('@')
        .map_or((body, None), |(name, v)| (name, Some(v)));
    let valid_part = |s: &str| {
        s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    let archive = |s: &str| {
        let s = s.to_ascii_lowercase();
        [".tgz", ".tar.gz", ".tar"]
            .iter()
            .any(|ext| s.ends_with(ext))
    };
    if version.is_none() && archive(name) {
        return None;
    }
    if let Some(v) = version
        && v != "*"
        && (archive(v)
            || !v
                .trim_start_matches(['~', '^'])
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            || !v
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".+-_~^*".contains(&b)))
    {
        return None;
    }
    if scoped.is_some() {
        let (scope, pkg) = name.split_once('/')?;
        (valid_part(scope) && valid_part(pkg)).then_some(())?;
        spec.get(..name.len() + 1)
    } else {
        valid_part(name).then_some(name)
    }
}

pub(super) const NPM_MISSING: &str =
    "this agent is installed with npm, which comes with Node.js; it is not on PATH";

/// Installs the package `npx` names into `staging` with `npm`: its command,
/// inside `staging`, and arguments.
pub(super) fn from_package(
    npx: &Value,
    staging: &Path,
    npm: Option<&Path>,
) -> Result<(PathBuf, Vec<String>)> {
    let Some(npm) = npm else {
        bail!(NPM_MISSING);
    };
    let package = text(npx, "package").unwrap_or_default();
    if package_name(package).is_none() {
        bail!("the registry must name an npm package");
    }
    #[cfg(windows)]
    let mut installer = {
        let dir = npm.parent().context("finding npm's directory")?;
        let script = dir.join("node_modules/npm/bin/npm-cli.js");
        let node = dir.join("node.exe");
        if !script.is_file() || !node.is_file() {
            bail!(
                "npm needs node.exe and node_modules/npm/bin/npm-cli.js in its installation directory"
            );
        }
        let mut command = Command::new(node);
        command.arg(script);
        command
    };
    #[cfg(not(windows))]
    let mut installer = Command::new(npm);
    let ran = installer
        .args(["install", "--prefix"])
        .arg(staging)
        .args(["--no-save", "--no-audit", "--no-fund", "--", package])
        .current_dir(staging)
        .stdin(Stdio::null())
        // Standard output carries only the command's own.
        .stdout(Stdio::null())
        .status()
        .map_err(|why| io_step("running", npm, why))?;
    if !ran.success() {
        bail!("npm could not install {}", shown(package));
    }
    let (command, args) =
        from_npm(staging, npx).context("the package installed no program to start")?;
    let command = command
        .strip_prefix(staging)
        .context("the package's program is outside its folder")?
        .to_owned();
    Ok((command, args))
}

/// The agent npm installed from the package `npx` names into `home`.
fn from_npm(home: &Path, npx: &Value) -> Option<(PathBuf, Vec<String>)> {
    let package = text(npx, "package")?;
    let name = package_name(package)?;
    let modules = home.join("node_modules");
    let manifest_path = modules.join(name).join("package.json");
    if !confined(home, &manifest_path) || !manifest_path.is_file() {
        return None;
    }
    let manifest = json(&manifest_path)?;
    let short = name.rsplit('/').next()?;
    let bin = match manifest.get("bin")? {
        Value::Object(bins) if bins.contains_key(short) => short,
        // The first by name, in whatever order the file lists them.
        Value::Object(bins) => bins.keys().min()?,
        Value::String(_) => short,
        _ => return None,
    };
    if inside(bin)?.components().count() != 1 {
        return None;
    }
    let command = executable_in(&modules.join(".bin"), bin)?;
    Some((command, strings(npx)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Registry npm specs select packages without reaching other source types.
    #[test]
    fn npm_specs_select_only_registry_packages() {
        for (spec, name) in [
            ("fixture", "fixture"),
            ("@scope/fixture", "@scope/fixture"),
            ("@scope/fixture@1.2.3", "@scope/fixture"),
            ("fixture@next", "fixture"),
            ("fixture@^1.2", "fixture"),
        ] {
            assert_eq!(package_name(spec), Some(name));
        }
        for spec in [
            "file:thing",
            "./fixture",
            "owner/repo",
            "https://example.com/a.tgz",
            "pkg@git+https://example.com/pkg",
            "pkg@..",
            "--global",
            "pkg@",
            "pkg.tgz",
            "pkg@some.tgz",
        ] {
            assert_eq!(package_name(spec), None);
        }
    }

    /// Of a package's commands the first by name is started, however its file orders them.
    #[cfg(unix)]
    #[test]
    fn a_packages_first_command_by_name_is_the_one_started() {
        use std::os::unix::fs::PermissionsExt;
        let home = std::env::temp_dir().join(format!("telmoni-agents-npm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let modules = home.join("node_modules");
        std::fs::create_dir_all(modules.join("pkg")).unwrap();
        std::fs::create_dir_all(modules.join(".bin")).unwrap();
        std::fs::write(
            modules.join("pkg/package.json"),
            r#"{"version":"1.0.0","bin":{"zeta":"z.js","alpha":"a.js"}}"#,
        )
        .unwrap();
        for command in ["zeta", "alpha"] {
            let path = modules.join(".bin").join(command);
            std::fs::write(&path, "").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let started = from_npm(&home, &serde_json::json!({ "package": "pkg@1.0.0" }));
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(started.unwrap().0, modules.join(".bin/alpha"));
    }
}
