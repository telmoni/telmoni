//! Scanning stays local. Only registry queries and installations fetch anything.

mod archive;
pub mod install;
mod known;
mod npm;
mod registry;
mod scan;
mod types;

pub use known::sign_in_with;
pub use scan::scan;
pub use types::{Agent, ByHand, Roots, Source};

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::output::{REDACTED, has_token, printable};

/// The file in an installed agent's folder that says how it is started.
const MANIFEST: &str = "agent.json";

/// Bounds the agent IDs accepted from a registry or at the terminal.
const SLUG_MAX: usize = 48;

/// Agent IDs must also be safe as single directory names.
#[must_use]
fn is_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= SLUG_MAX
        && s.split('-').all(|run| {
            !run.is_empty()
                && run
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

fn registry_id(id: &str) -> bool {
    is_slug(id) && plain_name(id)
}

/// The registry's stable version fits one directory name.
fn is_part(version: &str) -> bool {
    if version.len() > 255 {
        return false;
    }
    let mut parts = version.split('.');
    (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()))
    }) && parts.next().is_none()
}

/// Agent output can repeat an argument or registry field containing a credential.
pub(crate) fn shown(value: &str) -> String {
    let value = printable(value);
    if has_token(&value) {
        REDACTED.to_owned()
    } else {
        value
    }
}

fn environment(entry: &Value) -> Option<BTreeMap<String, String>> {
    let Some(env) = entry.get("env") else {
        return Some(BTreeMap::new());
    };
    env.as_object()?
        .iter()
        .map(|(k, v)| {
            let v = v.as_str()?;
            (!k.is_empty() && !k.contains(['=', '\0']) && !v.contains('\0'))
                .then(|| (k.clone(), v.to_owned()))
        })
        .collect()
}

#[cfg(windows)]
const EXECUTABLE_EXTENSIONS: &[&str] = &["exe", "com", "cmd", "bat"];

pub(crate) fn executable_in(dir: &Path, name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        EXECUTABLE_EXTENSIONS
            .iter()
            .map(|ext| dir.join(format!("{name}.{ext}")))
            .find(|path| is_executable(path))
    }
    #[cfg(not(windows))]
    {
        let path = dir.join(name);
        is_executable(&path).then_some(path)
    }
}

const MANIFEST_MOST: usize = 8 << 20;

/// A file can grow after its size is checked.
fn manifest_bytes(path: &Path) -> anyhow::Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    anyhow::ensure!(
        meta.is_file() && meta.len() <= MANIFEST_MOST as u64,
        "invalid installation record"
    );
    let mut bytes = Vec::new();
    file.take(MANIFEST_MOST as u64 + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() <= MANIFEST_MOST,
        "the installation record exceeds its size limit"
    );
    Ok(bytes)
}

/// The file at `path` as JSON, if it is there and parses.
fn json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&manifest_bytes(path).ok()?).ok()
}

/// Internal links are used by npm; their final targets must belong to this installation.
fn confined(root: &Path, path: &Path) -> bool {
    root.canonicalize()
        .is_ok_and(|root| path.canonicalize().is_ok_and(|p| p.starts_with(root)))
}

/// `relative` as a path that stays inside the folder it is joined to.
fn inside(relative: &str) -> Option<PathBuf> {
    if relative.contains(['\0', ':']) || relative.chars().any(char::is_control) {
        return None;
    }
    let path = Path::new(relative.strip_prefix("./").unwrap_or(relative));
    let stays = path.components().all(|part| match part {
        Component::Normal(name) => name.to_str().is_some_and(plain_name),
        _ => false,
    });
    (stays && !path.as_os_str().is_empty()).then(|| path.to_owned())
}

/// Windows device names, streams and trailing dots can alias another file.
fn plain_name(name: &str) -> bool {
    if name.ends_with(['.', ' ']) || name.contains(['\\', '/', ':']) {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !(stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        }))
}

/// The `args` of a registry entry's build, or of a manifest.
fn strings(entry: &Value) -> Option<Vec<String>> {
    let Some(args) = entry.get("args") else {
        return Some(Vec::new());
    };
    args.as_array()?
        .iter()
        .map(|arg| {
            arg.as_str()
                .filter(|s| !s.contains('\0'))
                .map(str::to_owned)
        })
        .collect()
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use nix::unistd::{AccessFlags, access};
        metadata.is_file() && access(path, AccessFlags::X_OK).is_ok()
    }
    #[cfg(windows)]
    {
        metadata.is_file()
            && path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
                EXECUTABLE_EXTENSIONS
                    .iter()
                    .any(|ext| ext.eq_ignore_ascii_case(s))
            })
    }
    #[cfg(not(any(unix, windows)))]
    {
        metadata.is_file()
    }
}

#[cfg(test)]
fn home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("telmoni-install-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    home
}
