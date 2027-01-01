//! The ACP Registry: what it lists, and which build of each agent in it is
//! for this computer. ⚠ Only `agent registry` and `agent install` go online:
//! a scan, a list and a chat read what is already here.

use std::{
    fs,
    io::{self, Read},
    path::PathBuf,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use ureq::tls::{RootCerts, TlsConfig};

use super::{Launch, PathCommand, Roots, inside, is_slug, platform};
use crate::text::printable;

pub const INDEX: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";

#[derive(Deserialize)]
struct Index {
    agents: Vec<Value>,
}

/// An agent as the registry has it.
#[derive(Deserialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub version: String,
    pub license: Option<String>,
    pub license_url: Option<String>,
    distribution: Value,
}

/// What of an agent is installed here.
pub enum SourcePackage {
    Binary {
        url: String,
        sha256: String,
        command: PathBuf,
    },
    Npm(String),
    Python(String),
}

/// The package and launch settings chosen for this computer.
pub struct Plan {
    pub source: SourcePackage,
    pub launch: Launch,
}

/// How a build may be packed, by the registry's format.
const TARS: [&str; 4] = [".tar.gz", ".tgz", ".tar.bz2", ".tbz2"];
const ZIP: &str = ".zip";

/// What the format has no build be. ⚠ A file named otherwise is the program
/// itself, so one of these would be run as one.
const NO_BUILD: [&str; 18] = [
    ".dmg",
    ".pkg",
    ".deb",
    ".rpm",
    ".msi",
    ".appimage",
    ".apk",
    ".snap",
    ".flatpak",
    ".tar",
    ".gz",
    ".bz2",
    ".xz",
    ".txz",
    ".zst",
    ".lzma",
    ".7z",
    ".rar",
];

/// Names a package can have that say nothing of whose it is.
const ANYBODYS: [&str; 6] = ["acp", "agent", "app", "cli", "code", "server"];

/// The name of the file at `url`, in small letters.
fn file_name(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    path.rsplit('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Whether the build at `url` is a tar archive by its name, or a zip.
pub(super) fn packed(url: &str) -> (bool, bool) {
    let name = file_name(url);
    (
        TARS.iter().any(|end| name.ends_with(end)),
        name.ends_with(ZIP),
    )
}

/// What is at `url`: the registry itself, or a build it lists.
pub fn download(url: &str) -> Result<impl Read + use<>> {
    // A build can be a hundred megabytes, over a slow connection.
    let (limit, seconds) = if url == INDEX {
        (8 << 20, 30)
    } else {
        (1 << 30, 1800)
    };
    // A separate public client never receives a Telmoni session.
    let client = ureq::Agent::config_builder()
        .https_only(true)
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_global(Some(Duration::from_secs(seconds)))
        .user_agent(concat!("telmoni/", env!("CARGO_PKG_VERSION")))
        .build()
        .new_agent();
    let reply = client
        .get(url)
        .call()
        .with_context(|| format!("could not download {url}"))?;
    ensure!(
        reply.status().is_success(),
        "could not download {url}: {}",
        reply.status()
    );
    Ok(reply.into_body().into_with_config().limit(limit).reader())
}

/// Every agent the registry has, as it is now: `fetch` gives what is at an
/// address.
pub fn catalog<R: Read>(fetch: impl Fn(&str) -> Result<R>) -> Result<Vec<Entry>> {
    let index: Index =
        serde_json::from_reader(fetch(INDEX)?).context("could not read the ACP Registry")?;
    let entries: Vec<Entry> = index
        .agents
        .into_iter()
        .filter_map(|value| serde_json::from_value(value).ok())
        .collect();
    ensure!(!entries.is_empty(), "the ACP Registry returned no agents");
    Ok(entries)
}

/// A refresh can add new local commands without a new release. The cache
/// contains no download URLs and is never consulted to install an agent.
pub fn cache_commands(roots: &Roots, entries: &[Entry]) -> Result<()> {
    roots.check_install_root()?;
    let commands: Vec<_> = entries.iter().flat_map(Entry::path_commands).collect();
    ensure!(
        !commands.is_empty(),
        "the registry provided no commands for this platform"
    );
    roots.ensure_directory()?;
    let temp = roots
        .installed
        .join(format!("{}.new", uuid::Uuid::now_v7()));
    let mut file = fs::File::create_new(&temp)?;
    let result = serde_json::to_writer(&mut file, &commands)
        .map_err(io::Error::other)
        .and_then(|()| fs::rename(&temp, roots.path_cache()));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result.context("could not save the offline command list")
}

impl Entry {
    /// An archive can contain parent directories. A scoped package can have
    /// a version and a scope. Only a single executable name belongs on PATH,
    /// and one that anybody's program could have is no name for this agent's:
    /// it is then looked for by its ID.
    fn path_commands(&self) -> Vec<PathCommand> {
        if !is_slug(&self.id) {
            return Vec::new();
        }
        let mut commands = Vec::new();
        let mut add = |command: &str, spec: &Value| {
            let Ok(launch) = Launch::read(spec) else {
                return;
            };
            commands.push(PathCommand {
                id: self.id.clone(),
                name: self.name.clone(),
                command: command.to_owned(),
                args: launch.args,
                env: launch.env,
            });
        };
        let build = &self.distribution["binary"][platform()];
        if let Some(path) = build["cmd"].as_str().and_then(inside)
            && let Some(program) = path.file_name().and_then(|s| s.to_str())
        {
            add(program, build);
        }
        for (key, npm) in [("npx", true), ("uvx", false)] {
            let spec = &self.distribution[key];
            if let Ok(package) = self.package(spec, npm)
                && let Some(program) = package.rsplit('/').next()
            {
                let program = if ANYBODYS.contains(&program) {
                    &self.id
                } else {
                    program
                };
                add(program, spec);
            }
        }
        commands
    }

    /// What of it is installed here: its build for this computer, where one
    /// can be checked, else its package.
    pub fn plan(&self) -> Result<Plan> {
        let numbered = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        ensure!(
            is_slug(&self.id)
                && self.version.split('.').count() == 3
                && self.version.split('.').all(numbered),
            "invalid registry ID or version"
        );
        let packages = [("npx", true), ("uvx", false)];
        let package = packages
            .iter()
            .find_map(|(key, npm)| Some((self.distribution.get(key)?, *npm)));
        let build = &self.distribution["binary"][platform()];
        let (source, spec) = match (self.build(build), package) {
            (Ok(source), _) => (source, build),
            (Err(_), Some((spec, true))) => (SourcePackage::Npm(self.package(spec, true)?), spec),
            (Err(_), Some((spec, false))) => {
                (SourcePackage::Python(self.package(spec, false)?), spec)
            }
            (Err(why), None) => return Err(why),
        };
        let launch = Launch::read(spec)?;
        Ok(Plan { source, launch })
    }

    /// `build` as it can be installed.
    fn build(&self, build: &Value) -> Result<SourcePackage> {
        ensure!(!build.is_null(), "it has no build for {}", platform());
        let hash = build["sha256"]
            .as_str()
            .context("the registry has no SHA-256 to check its build by")?;
        ensure!(
            hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid SHA-256"
        );
        let url = build["archive"]
            .as_str()
            .filter(|s| s.starts_with("https://") && printable(s) == *s)
            .context("expected an HTTPS download")?;
        let (tar, zip) = packed(url);
        let name = file_name(url);
        if !tar && !zip && NO_BUILD.iter().any(|end| name.ends_with(end)) {
            bail!("its build is of a kind the registry does not have: {name}");
        }
        let command = build["cmd"]
            .as_str()
            .and_then(inside)
            .context("invalid registry command")?;
        Ok(SourcePackage::Binary {
            url: url.to_owned(),
            sha256: hash.to_owned(),
            command,
        })
    }

    /// The index pins releases. Never interpret an arbitrary URL, path, option
    /// or version range as an installable package.
    fn package(&self, spec: &Value, npm: bool) -> Result<String> {
        let package = spec["package"].as_str().context("missing package name")?;
        let name = package
            .strip_suffix(&format!("@{}", self.version))
            .or_else(|| {
                (!npm)
                    .then(|| package.strip_suffix(&format!("=={}", self.version)))
                    .flatten()
            })
            .unwrap_or(package);
        let valid = |s: &str| {
            s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        };
        let scoped = npm
            && name
                .strip_prefix('@')
                .and_then(|s| s.split_once('/'))
                .is_some_and(|(scope, short)| valid(scope) && valid(short));
        ensure!(
            valid(name) || scoped,
            "invalid package name or mismatched version"
        );
        Ok(name.to_owned())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use serde_json::json;

    use crate::agents::fixtures::agent;

    /// A package's name is a guess at its program's. One that says nothing of
    /// whose it is would take any program called so for that agent.
    #[test]
    fn a_package_called_cli_is_no_name_for_a_program_on_path() {
        let commands = |package: &str| {
            let mut entry = agent(json!({"npx": {"package": package}}));
            "vendor".clone_into(&mut entry.id);
            let commands: Vec<_> = entry
                .path_commands()
                .into_iter()
                .map(|c| c.command)
                .collect();
            commands
        };
        assert_eq!(commands("@vendor/cli@1.2.3"), ["vendor"]);
        assert_eq!(commands("@vendor/tool@1.2.3"), ["tool"]);
    }
}
