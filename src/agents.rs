//! Finding and installing programs that speak the Agent Client Protocol.
//!
//! [`scan`] reads local manifests and checks executables. It starts no agent,
//! opens no credentials and never goes online. [`registry`] selects a release
//! and [`install`] installs it after the caller confirms the plan.

pub mod install;
pub mod registry;

#[cfg(all(test, unix))]
mod fixtures;

use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
    process::Command,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::acp::text;

/// Where to look for programs. Only absolute directories are used.
#[derive(Debug, Clone, Default)]
pub struct Roots {
    /// The directories of `PATH`, in order.
    pub path: Vec<PathBuf>,
    /// Platform data directory containing ACP editors' installations.
    pub data: Option<PathBuf>,
    /// Telmoni's own installs, separate from those of ACP editors.
    pub installed: PathBuf,
}

/// Where an agent was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Path,
    Editor,
    Registry,
    /// Named by the person, with `agent add --command`.
    ByHand,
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
    pub env: BTreeMap<String, String>,
}

impl Agent {
    /// Prepare the command for [`crate::acp::Process::start_command`] or [`crate::acp::ask_each`].
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.command);
        command.args(&self.args).envs(&self.env);
        command
    }

    /// Whether it can be started: by its settings, which a person can write
    /// by hand, no less than by what adds one. ⚠ A command that is no whole
    /// path would be whatever the working directory has by that name.
    fn is_there(&self) -> bool {
        is_slug(&self.id) && self.command.is_absolute() && is_executable(&self.command)
    }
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

impl ByHand {
    fn agent(&self) -> Agent {
        Agent {
            id: self.id.clone(),
            name: self.id.clone(),
            version: None,
            command: self.command.clone(),
            args: self.args.clone(),
            source: Source::ByHand,
            env: BTreeMap::new(),
        }
    }
}

/// Every agent found under `roots` or named in `by_hand`, one per id,
/// ordered by id. A manual command wins, then a registry install made with
/// Telmoni, then PATH, then copies installed by ACP editors. ⚠ An ID the
/// person named a command for is that program's alone: with it gone there is
/// no such agent, and not another one they did not choose.
pub fn scan(roots: &Roots, by_hand: &[ByHand]) -> Vec<Agent> {
    let named = by_hand.iter().map(ByHand::agent);
    let installed = directories(&roots.installed)
        .into_iter()
        .filter_map(|home| roots.installed_agent(home.file_name()?.to_str()?));
    let editors = roots.data.as_deref().map_or_default(in_editors);
    let mut found: Vec<Agent> = Vec::new();
    for agent in named.chain(installed).chain(on_path(roots)).chain(editors) {
        if !found.iter().any(|known| known.id == agent.id) {
            found.push(agent);
        }
    }
    found.retain(|agent| agent.source != Source::ByHand || agent.is_there());
    found.sort_by(|a, b| a.id.cmp(&b.id));
    found
}

/// Arguments and environment of a registry distribution, whether it was
/// installed here or by an ACP editor.
#[derive(Deserialize, Default)]
pub struct Launch {
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

impl Launch {
    fn read(spec: &Value) -> anyhow::Result<Self> {
        let launch: Launch = serde_json::from_value(spec.clone())?;
        anyhow::ensure!(
            launch
                .env
                .iter()
                .all(|(k, v)| !k.is_empty() && !k.contains(['=', '\0']) && !v.contains('\0'))
                && launch.args.iter().all(|s| !s.contains('\0')),
            "invalid agent launch settings"
        );
        Ok(launch)
    }
}

/// Just the information a PATH lookup needs. An independent install may
/// have a different version from the one offered by the registry.
#[derive(Serialize, Deserialize)]
struct PathCommand {
    id: String,
    name: String,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    env: BTreeMap<String, String>,
}

/// The first scan works even before a registry refresh. Only the aliases
/// for independently distributed programs survive a successful refresh.
#[derive(Deserialize)]
struct Offline {
    aliases: Vec<PathCommand>,
    commands: Vec<PathCommand>,
}

impl Roots {
    fn search_path(&self) -> impl Iterator<Item = &PathBuf> {
        self.path.iter().filter(|dir| dir.is_absolute())
    }

    fn find_program(&self, name: &str) -> Option<PathBuf> {
        self.search_path()
            .map(|dir| dir.join(name))
            .find(|path| is_executable(path))
    }

    /// Check before asking for confirmation, but create nothing until then.
    fn check_install_root(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.installed.is_absolute(),
            "the agent installation directory must be an absolute path"
        );
        Ok(())
    }

    /// Registry metadata and installed programs share this private directory.
    fn ensure_directory(&self) -> anyhow::Result<()> {
        use anyhow::Context as _;
        crate::private_dir(&self.installed)
            .with_context(|| format!("could not make {}", self.installed.display()))
    }

    pub fn path_cache(&self) -> PathBuf {
        self.installed.join(format!("path-{}.json", platform()))
    }

    /// Look up a single Telmoni installation without scanning PATH or editors.
    pub fn installed_agent(&self, id: &str) -> Option<Agent> {
        self.check_install_root().ok()?;
        if !is_slug(id) {
            return None;
        }
        let home = self.installed.join(id);
        let entry: Installation = serde_json::from_value(json(&home.join("agent.json"))?).ok()?;
        let command = home.join(inside(entry.command.to_str()?)?);
        is_executable(&command).then(|| Agent {
            id: id.to_owned(),
            name: entry.name,
            version: Some(entry.version),
            command,
            args: entry.args,
            env: entry.env,
            source: Source::Registry,
        })
    }
}

/// What this program has of the agents without the registry.
fn offline() -> Offline {
    serde_json::from_str(include_str!("../resources/acp-path.json"))
        .expect("bundled ACP command data")
}

/// The programs that people know an agent by, each with the agent's id: what
/// they type to start it, wherever this one was found.
#[must_use]
pub fn by_program() -> Vec<(String, String)> {
    let aliases = offline().aliases.into_iter();
    aliases.map(|alias| (alias.command, alias.id)).collect()
}

fn on_path(roots: &Roots) -> Vec<Agent> {
    let offline = offline();
    let cache = roots.path_cache();
    let commands = if cache.is_absolute() {
        std::fs::read(&cache)
            .ok()
            .and_then(|data| serde_json::from_slice::<Vec<PathCommand>>(&data).ok())
    } else {
        None
    };
    let mut found: Vec<Agent> = Vec::new();
    for spec in offline
        .aliases
        .into_iter()
        .chain(commands.unwrap_or(offline.commands))
    {
        if !is_slug(&spec.id) || Path::new(&spec.command).file_name() != Some(spec.command.as_ref())
        {
            continue;
        }
        let Some(command) = roots.find_program(&spec.command) else {
            continue;
        };
        // The registry can retain a legacy ID for the same executable.
        if found
            .iter()
            .any(|a| a.command == command && a.args == spec.args && a.env == spec.env)
        {
            continue;
        }
        found.push(Agent {
            id: spec.id,
            name: spec.name,
            version: None,
            command,
            args: spec.args,
            source: Source::Path,
            env: spec.env,
        });
    }
    found
}

/// A successful install records how to start the agent offline. The command
/// is relative to its private directory, including for package managers.
#[derive(Serialize, Deserialize)]
struct Installation {
    name: String,
    version: String,
    command: PathBuf,
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

/// Only immediate children. Use a stable order when two editors have the same agent.
fn directories(root: &Path) -> Vec<PathBuf> {
    if !root.is_absolute() {
        return Vec::new();
    }
    let mut folders: Vec<_> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        // A person can keep one elsewhere, with a link in its place.
        .filter(|path| path.is_dir())
        .collect();
    folders.sort();
    folders
}

fn in_editors(data: &Path) -> Vec<Agent> {
    directories(data)
        .into_iter()
        .flat_map(|dir| in_editor(&dir.join("external_agents/registry")))
        .collect()
}

fn in_editor(registry: &Path) -> Vec<Agent> {
    let Some(listed) = json(&registry.join("registry.json")) else {
        return Vec::new();
    };
    listed
        .get("agents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| installed(registry, entry))
        .collect()
}

/// An editor's registry lists uninstalled agents too. Check for an actual
/// executable before offering a command.
fn installed(registry: &Path, entry: &Value) -> Option<Agent> {
    let id = text(entry, "id").filter(|id| is_slug(id))?;
    let distribution = entry.get("distribution")?;
    let (command, version, launch) = distribution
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
        args: launch.args,
        source: Source::Editor,
        env: launch.env,
    })
}

/// How an installed agent is started: its command, version and arguments.
type Start = (PathBuf, Option<String>, Launch);

/// An agent unpacked from an archive: `home` holds a folder per version.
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
    Some((
        newest.path().join(command),
        version,
        Launch::read(build).ok()?,
    ))
}

/// An agent installed from npm into `home`.
fn from_npm(home: &Path, npx: &Value) -> Option<Start> {
    let package = text(npx, "package")?;
    // The version follows the last `@`; a scope's leads the name.
    let name = match package.rsplit_once('@') {
        Some((name, _version)) if !name.is_empty() => name,
        _ => package,
    };
    let (command, version) = npm_command(home, name)?;
    Some((command, version, Launch::read(npx).ok()?))
}

/// The program of the package `name` that `npx` would run, with the version
/// installed: the only one it has, by whatever names, or the one named as the
/// package is. ⚠ Of several others, none is taken for the agent.
fn npm_command(home: &Path, name: &str) -> Option<(PathBuf, Option<String>)> {
    let modules = home.join("node_modules");
    let manifest = json(&modules.join(inside(name)?).join("package.json"))?;
    let short = name.rsplit('/').next()?;
    let bin = match manifest.get("bin")? {
        Value::Object(bins) if bins.contains_key(short) => short,
        Value::Object(bins) => {
            let (name, program) = bins.iter().next()?;
            if bins.values().any(|other| other != program) {
                return None;
            }
            name
        }
        Value::String(_) => short,
        _ => return None,
    };
    let command = modules.join(".bin").join(inside(bin)?);
    is_executable(&command).then(|| {
        let version = text(&manifest, "version").map(str::to_owned);
        (command, version)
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

/// This machine as the registry keys an agent's builds.
pub fn platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    let musl = cfg!(target_os = "linux") && uses_musl(Path::new("/"));
    let suffix = if musl { "-musl" } else { "" };
    format!("{os}-{}{suffix}", std::env::consts::ARCH)
}

/// Whether the programs of the system at `root` run on musl, by the loader
/// it has for them. ⚠ Not as this program was built: one that runs anywhere
/// is built for musl. A system with both is not a musl one, and one with
/// neither says nothing.
fn uses_musl(root: &Path) -> bool {
    let arch = std::env::consts::ARCH;
    let glibc = match arch {
        "x86_64" => "lib64/ld-linux-x86-64.so.2".to_owned(),
        arch => format!("lib/ld-linux-{arch}.so.1"),
    };
    if root.join(glibc).exists() {
        return false;
    }
    root.join(format!("lib/ld-musl-{arch}.so.1")).exists() || cfg!(target_env = "musl")
}

pub fn is_executable(path: &Path) -> bool {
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

/// The longest an agent's ID can be. The registry sets no limit, but a file's
/// name holds 255 bytes, and an ID with `.lock` behind it is one.
pub const SLUG_MAX: usize = 250;

/// Whether `s` can be an agent's ID: all the registry allows, and a digit in
/// front too. It is also the name of a folder, and an argument, so it holds
/// nothing else and never begins with a hyphen.
#[must_use]
pub fn is_slug(s: &str) -> bool {
    (1..=SLUG_MAX).contains(&s.len())
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The builds looked for are those of the system this runs on, however
    /// this program was itself built.
    #[test]
    fn the_system_says_which_builds_run_on_it() {
        let root = std::env::temp_dir().join(format!("telmoni-libc-{}", std::process::id()));
        let arch = std::env::consts::ARCH;
        let musl = root.join(format!("lib/ld-musl-{arch}.so.1"));
        let glibc = match arch {
            "x86_64" => root.join("lib64/ld-linux-x86-64.so.2"),
            arch => root.join(format!("lib/ld-linux-{arch}.so.1")),
        };
        for loader in [&musl, &glibc] {
            std::fs::create_dir_all(loader.parent().unwrap()).unwrap();
        }
        assert_eq!(uses_musl(&root), cfg!(target_env = "musl"));
        std::fs::write(&musl, "").unwrap();
        assert!(uses_musl(&root));
        std::fs::write(&glibc, "").unwrap();
        assert!(!uses_musl(&root));
        std::fs::remove_file(&musl).unwrap();
        assert!(!uses_musl(&root));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// ⚠ A folder named relative to the working directory is that folder's,
    /// and nothing there is taken for an agent of the person's.
    #[cfg(unix)]
    #[test]
    fn no_agent_is_looked_for_relative_to_the_working_directory() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("telmoni-roots-{}", std::process::id()));
        let plant = |path: &str, held: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, held).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        plant("bin/on-path", "#!/bin/sh\n");
        plant(
            &format!("here/path-{}.json", platform()),
            r#"[{ "id": "on-path", "name": "On Path", "command": "on-path" }]"#,
        );
        plant("here/installed/run", "#!/bin/sh\n");
        plant(
            "here/installed/agent.json",
            r#"{ "name": "Installed", "version": "1.0.0", "command": "run", "args": [] }"#,
        );
        plant(
            "data/editor/external_agents/registry/registry.json",
            &serde_json::json!({ "agents": [{ "id": "in-editor", "distribution":
                { "binary": { platform(): { "cmd": "./run" } } } }] })
            .to_string(),
        );
        plant(
            "data/editor/external_agents/registry/in-editor/v_1.0.0/run",
            "#!/bin/sh\n",
        );
        // The same folder, by way of the one this runs in.
        let here = std::env::current_dir().unwrap();
        let up: PathBuf = here.components().skip(1).map(|_| "..").collect();
        let relative = up.join(root.strip_prefix("/").unwrap());
        assert!(relative.join("bin/on-path").exists());
        let roots = |named_so: &str| {
            let at = |name: &str| {
                let root = if name == named_so { &relative } else { &root };
                root.join(name)
            };
            Roots {
                path: vec![at("bin")],
                data: Some(at("data")),
                installed: at("here"),
            }
        };
        let found = |named_so: &str| -> Vec<String> {
            scan(&roots(named_so), &[])
                .into_iter()
                .map(|one| one.id)
                .collect()
        };
        assert_eq!(found("none"), ["in-editor", "installed", "on-path"]);
        assert_eq!(found("bin"), ["in-editor", "installed"]);
        assert_eq!(found("data"), ["installed", "on-path"]);
        // What is on the path is known from here too.
        assert_eq!(found("here"), ["in-editor"]);
        let relative = roots("here");
        assert!(relative.installed_agent("installed").is_none());
        assert_eq!(
            roots("none").installed_agent("installed").unwrap().command,
            root.join("here/installed/run")
        );

        // Writes must use the same absolute directory a scan would read.
        struct Unexpected;
        impl install::Confirmation for Unexpected {
            fn confirm(
                &mut self,
                _: &registry::Entry,
                _: &registry::Plan,
                _: &Path,
            ) -> anyhow::Result<bool> {
                panic!("asked to install into a relative directory")
            }
        }
        let entry = fixtures::release();
        let before = std::fs::read(relative.path_cache()).unwrap();
        assert!(install::install(&entry, &relative, Unexpected, |_| Ok(std::io::empty())).is_err());
        assert!(registry::cache_commands(&relative, &[entry]).is_err());
        assert_eq!(std::fs::read(relative.path_cache()).unwrap(), before);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
