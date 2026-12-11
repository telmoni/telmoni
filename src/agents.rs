//! The coding agents on this machine that speak the Agent Client Protocol.
//!
//! Finding one reads directories and nothing else: no agent is started, no
//! credential is opened and nothing is fetched.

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
    /// The folder Zed keeps the agents it installed in.
    pub zed: Option<PathBuf>,
}

/// Where an agent was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Path,
    Zed,
    /// Named by the person, with `agent add --command`.
    ByHand,
}

impl Source {
    /// The source as a scan names it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Path => "PATH",
            Self::Zed => "Zed",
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
    pub source: Source,
}

impl Agent {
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
/// install, then Zed's copy. One named by hand whose command is gone, or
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
            source: Source::ByHand,
        })
        .collect();
    let zed = roots.zed.as_deref().map_or_default(in_zed);
    for agent in on_path(&roots.path).into_iter().chain(zed) {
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
                .map(|dir| dir.join(known.command))
                .find(|path| is_executable(path))?;
            Some(Agent {
                id: known.id.to_owned(),
                name: known.name.to_owned(),
                version: None,
                command,
                args: known.args.iter().map(|arg| (*arg).to_owned()).collect(),
                source: Source::Path,
            })
        })
        .collect()
}

/// The agents Zed has installed under `dir`, as its copy of the protocol's
/// registry describes them. A registry that is missing or unreadable means
/// none.
fn in_zed(dir: &Path) -> Vec<Agent> {
    let registry = dir.join("registry");
    let Some(listed) = json(&registry.join("registry.json")) else {
        debug!(dir = %dir.display(), "no agent registry from Zed");
        return Vec::new();
    };
    listed
        .get("agents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| installed(&registry, entry))
        .collect()
}

/// `entry` as an agent, if Zed has it installed. ⚠ The registry is a file
/// Zed downloaded: nothing it names may lead outside `registry`.
fn installed(registry: &Path, entry: &Value) -> Option<Agent> {
    let id = text(entry, "id").filter(|id| is_slug(id))?;
    let distribution = entry.get("distribution")?;
    let (command, version, args) = distribution
        .get("binary")
        .and_then(|binary| unpacked(&registry.join(id), binary))
        .or_else(|| {
            let npx = distribution.get("npx")?;
            from_npm(&registry.join("npx").join(id), npx)
        })?;
    Some(Agent {
        id: id.to_owned(),
        name: text(entry, "name").unwrap_or(id).to_owned(),
        version,
        command,
        args,
        source: Source::Zed,
    })
}

/// How an installed agent is started: its command, version and arguments.
type Start = (PathBuf, Option<String>, Vec<String>);

/// An agent Zed unpacked from an archive: `home` holds a folder per version.
fn unpacked(home: &Path, binary: &Value) -> Option<Start> {
    let build = binary.get(platform())?;
    let command = inside(text(build, "cmd")?)?;
    let newest = std::fs::read_dir(home)
        .ok()?
        .flatten()
        .filter(|version| is_executable(&version.path().join(&command)))
        .max_by_key(|version| version.metadata().and_then(|m| m.modified()).ok())?;
    let version = newest
        .file_name()
        .to_str()
        .and_then(|name| name.strip_prefix("v_"))
        .and_then(|rest| rest.split('_').next())
        .map(str::to_owned);
    Some((newest.path().join(command), version, strings(build)))
}

/// An agent Zed installed from npm into `home`.
fn from_npm(home: &Path, npx: &Value) -> Option<Start> {
    let package = text(npx, "package")?;
    // The version follows the last `@`; a scope's leads the name.
    let name = match package.rsplit_once('@') {
        Some((name, _version)) if !name.is_empty() => name,
        _ => package,
    };
    let modules = home.join("node_modules");
    let manifest = json(&modules.join(inside(name)?).join("package.json"))?;
    let short = name.rsplit('/').next()?;
    let bin = match manifest.get("bin")? {
        Value::Object(bins) if bins.contains_key(short) => short,
        // The first by name, in whatever order the file lists them.
        Value::Object(bins) => bins.keys().min()?,
        Value::String(_) => short,
        _ => return None,
    };
    let command = modules.join(".bin").join(inside(bin)?);
    is_executable(&command).then(|| {
        let version = text(&manifest, "version").map(str::to_owned);
        (command, version, strings(npx))
    })
}

/// The file at `path` as JSON, if it is there and parses.
fn json(path: &Path) -> Option<Value> {
    let contents = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&contents).ok()
}

/// `relative` as a path that stays inside the folder it is joined to.
fn inside(relative: &str) -> Option<PathBuf> {
    let path = Path::new(relative.strip_prefix("./").unwrap_or(relative));
    let stays = path
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    (stays && !path.as_os_str().is_empty()).then(|| path.to_owned())
}

/// The `args` of a registry entry's build.
fn strings(build: &Value) -> Vec<String> {
    build
        .get("args")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_owned))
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
    #[cfg(not(unix))]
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
