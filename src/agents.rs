//! The coding agents on this machine that speak the Agent Client Protocol.
//!
//! Finding one reads directories and nothing else: no agent is started, no
//! credential is opened and nothing is fetched. `install` fetches one.

pub mod install;

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::debug;

use crate::acp::text;
use crate::client::is_slug;
use crate::transport::printable;

/// Where a scan looks, as `main` read them from the environment.
#[derive(Debug, Clone, Default)]
pub struct Roots {
    /// The directories of `PATH`, in order.
    pub path: Vec<PathBuf>,
    /// The folder `agent install` puts agents in.
    pub installed: Option<PathBuf>,
    /// The registry `agent registry` and `agent install` read.
    pub registry: String,
}

/// The file in an installed agent's folder that says how it is started.
const MANIFEST: &str = "agent.json";

/// Where an agent was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Path,
    /// Put in this CLI's folder by `agent install`.
    Installed,
    /// Named by the person, with `agent add --command`.
    ByHand,
}

impl Source {
    /// The source as a scan names it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Path => "PATH",
            Self::Installed => "registry",
            Self::ByHand => "you",
        }
    }
}

/// An agent found on this machine, and how it is started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub source: Source,
}

impl Agent {
    pub(crate) fn program(&self) -> std::process::Command {
        let mut program = std::process::Command::new(&self.command);
        program.args(&self.args).envs(&self.env);
        program
    }

    /// The command that starts it, as a person would type it. ⚠ Its path and
    /// arguments come from files on disk, so each passes through `printable`.
    pub fn command_line(&self) -> String {
        let mut line = printable(&self.command.to_string_lossy());
        for arg in &self.args {
            line.push(' ');
            line.push_str(&printable(arg));
        }
        line
    }
}

/// A coding agent this CLI knows: one entry in `KNOWN` is all another needs.
struct Known {
    /// The id the protocol's registry gives it.
    id: &'static str,
    /// Its name there.
    name: &'static str,
    /// The program that is this agent when it is on `PATH`.
    command: &'static str,
    /// The arguments that start that program speaking the protocol.
    args: &'static [&'static str],
    /// The command a person signs in to it with, in its own program, where
    /// it was tried. ⚠ Shown, never run: a sign-in is the person's.
    sign_in: Option<&'static str>,
}

/// The coding agents this CLI knows by name.
const KNOWN: &[Known] = &[
    Known {
        id: "antigravity-acp",
        name: "Google Antigravity",
        command: "agy",
        args: &["acp"],
        sign_in: None,
    },
    Known {
        id: "claude-acp",
        name: "Claude Agent",
        command: "claude-agent-acp",
        args: &[],
        sign_in: Some("claude auth login"),
    },
    Known {
        id: "cline",
        name: "Cline",
        command: "cline",
        args: &["--acp"],
        sign_in: None,
    },
    Known {
        id: "codex-acp",
        name: "Codex",
        command: "codex-acp",
        args: &[],
        sign_in: Some("codex login"),
    },
    Known {
        id: "cursor",
        name: "Cursor",
        command: "cursor-agent",
        args: &["acp"],
        sign_in: None,
    },
    Known {
        id: "factory-droid",
        name: "Factory Droid",
        command: "droid",
        args: &["exec", "--output-format", "acp"],
        sign_in: None,
    },
    Known {
        id: "gemini",
        name: "Gemini CLI",
        command: "gemini",
        args: &["--acp"],
        sign_in: None,
    },
    Known {
        id: "github-copilot-cli",
        name: "GitHub Copilot",
        command: "copilot",
        args: &["--acp"],
        sign_in: None,
    },
    Known {
        id: "goose",
        name: "goose",
        command: "goose",
        args: &["acp"],
        sign_in: None,
    },
    Known {
        id: "grok-build",
        name: "Grok Build",
        command: "grok",
        args: &["agent", "stdio"],
        sign_in: None,
    },
    Known {
        id: "kimi-code",
        name: "Kimi Code",
        command: "kimi",
        args: &["acp"],
        sign_in: None,
    },
    Known {
        id: "kiro",
        name: "Kiro CLI",
        command: "kiro-cli",
        args: &["acp"],
        sign_in: None,
    },
    Known {
        id: "mistral-vibe",
        name: "Mistral Vibe",
        command: "vibe-acp",
        args: &[],
        sign_in: None,
    },
    Known {
        id: "opencode",
        name: "OpenCode",
        command: "opencode",
        args: &["acp"],
        sign_in: None,
    },
    Known {
        id: "qwen-code",
        name: "Qwen Code",
        command: "qwen",
        args: &["--acp"],
        sign_in: None,
    },
];

/// The command a person signs in to the agent `id` with, where this CLI
/// knows it.
pub fn sign_in_with(id: &str) -> Option<&'static str> {
    KNOWN.iter().find(|known| known.id == id)?.sign_in
}

/// An agent the person named themselves: any program that speaks the
/// protocol, wherever it is installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByHand {
    pub id: String,
    pub command: PathBuf,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

/// Every agent found under `roots` or named in `by_hand`, one per id,
/// ordered by id. What the person named wins, then one on `PATH`, their own
/// install, then one `agent install` put here. One named by hand whose command is gone, or
/// that `agent add` would refuse, is not found.
pub fn scan(roots: &Roots, by_hand: &[ByHand]) -> Vec<Agent> {
    let mut found: Vec<Agent> = by_hand
        .iter()
        .filter(|agent| {
            is_slug(&agent.id) && agent.command.is_absolute() && is_executable(&agent.command)
        })
        .map(|agent| Agent {
            id: agent.id.clone(),
            name: agent.id.clone(),
            version: None,
            command: agent.command.clone(),
            args: agent.args.clone(),
            env: BTreeMap::new(),
            source: Source::ByHand,
        })
        .collect();
    let installed = roots.installed.as_deref().map_or_default(installed_in);
    for agent in on_path(&roots.path).into_iter().chain(installed) {
        if !found.iter().any(|known| known.id == agent.id) {
            found.push(agent);
        }
    }
    found.sort_by(|a, b| a.id.cmp(&b.id));
    found
}

fn on_path(dirs: &[PathBuf]) -> Vec<Agent> {
    KNOWN
        .iter()
        .filter_map(|known| {
            let command = dirs
                .iter()
                .find_map(|dir| executable_in(dir, known.command))?;
            Some(Agent {
                id: known.id.to_owned(),
                name: known.name.to_owned(),
                version: None,
                command,
                args: known.args.iter().map(|arg| (*arg).to_owned()).collect(),
                env: BTreeMap::new(),
                source: Source::Path,
            })
        })
        .collect()
}

/// The agents `agent install` put under `dir`, as each one's manifest says
/// it is started. One whose manifest is missing or unreadable is not found.
fn installed_in(dir: &Path) -> Vec<Agent> {
    if !dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        return Vec::new();
    }
    let mut found: Vec<Agent> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let id = entry
                .file_name()
                .to_str()
                .filter(|id| install::registry_id(id))?
                .to_owned();
            let folder = entry.path();
            let manifest_path = folder.join(MANIFEST);
            if !entry.file_type().ok()?.is_dir()
                || !manifest_path.symlink_metadata().ok()?.is_file()
            {
                return None;
            }
            let manifest = json(&manifest_path)?;
            let version = text(&manifest, "version").filter(|v| install::is_part(v))?;
            let relative = inside(text(&manifest, "command")?)?;
            let kept = folder.join(version);
            if !relative.starts_with(version) || !kept.symlink_metadata().ok()?.is_dir() {
                return None;
            }
            let command = folder.join(relative);
            let env = environment(&manifest)?;
            let args = strings(&manifest)?;
            (confined(&kept, &command) && is_executable(&command)).then(|| Agent {
                name: text(&manifest, "name").unwrap_or(&id).to_owned(),
                version: text(&manifest, "version").map(str::to_owned),
                command,
                args,
                env,
                source: Source::Installed,
                id,
            })
        })
        .collect();
    found.sort_by(|a, b| a.id.cmp(&b.id));
    if found.is_empty() {
        debug!(dir = %dir.display(), "no agents installed");
    }
    found
}

/// How an installed agent is started: its command, version and arguments.
type Start = (PathBuf, Option<String>, Vec<String>);

/// The agent npm installed from the package `npx` names into `home`.
fn from_npm(home: &Path, npx: &Value) -> Option<Start> {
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
    let version = text(&manifest, "version").map(str::to_owned);
    Some((command, version, strings(npx)?))
}

/// npm accepts local files and remote URLs as install specs; the registry names a package.
fn package_name(spec: &str) -> Option<&str> {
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

pub(crate) fn executable_in(dir: &Path, name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        ["exe", "com", "cmd", "bat"]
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

/// This machine as the registry keys an agent's builds.
fn platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    format!("{os}-{}", std::env::consts::ARCH)
}

pub(crate) fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(windows)]
    {
        metadata.is_file()
            && path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
                ["exe", "com", "cmd", "bat"]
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
mod tests {
    use super::*;

    /// A sign-in is named for the agents it was tried with, and no other.
    #[test]
    fn sign_in_is_named_only_where_known() {
        assert_eq!(sign_in_with("claude-acp"), Some("claude auth login"));
        assert_eq!(sign_in_with("codex-acp"), Some("codex login"));
        assert_eq!(sign_in_with("gemini"), None);
        assert_eq!(sign_in_with("mine"), None);
    }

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
