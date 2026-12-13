//! `agent install`: an agent from the protocol's registry, put in this CLI's
//! own folder, so no editor has to have installed it first.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufRead, Read, Seek};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::{
    Agent, MANIFEST, Source, confined, from_npm, inside, is_executable, platform, strings,
};
use crate::acp::text;
use crate::auth::storage::{private_dir, private_file, write_replacing};
use crate::chat::runs::delete;
use crate::client::is_slug;
use crate::config::{add_agent, load_config};
use crate::transport::{check_reached_from, download, download_into, printable};

/// The protocol's registry of agents, the one an editor reads.
pub const REGISTRY: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";

/// The largest registry read.
const REGISTRY_MOST: usize = 8 << 20;

/// The largest build downloaded.
const BUILD_MOST: usize = 1 << 30;

/// An agent the registry offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offered {
    pub id: String,
    pub name: String,
    pub version: String,
    pub way: Way,
    pub env: BTreeMap<String, String>,
}

/// How an offered agent is installed on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    /// A build for this machine, checked against its SHA-256.
    Build {
        archive: String,
        sha256: String,
        command: PathBuf,
        args: Vec<String>,
    },
    /// A package npm installs.
    Npm { npx: Value },
    /// A build with no SHA-256, and no package: never installed unchecked.
    Unchecked,
    /// Unusable launch metadata in the registry.
    Invalid(&'static str),
    /// A Python package uv runs, which this CLI does not install.
    Uvx,
    /// Nothing for this machine.
    Elsewhere,
}

impl Way {
    /// The way as `agent registry` lists it.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Build { .. } => "download",
            Self::Npm { .. } => "npm",
            Self::Invalid(reason) => reason,
            Self::Unchecked => "no checksum",
            Self::Uvx => "uvx only",
            Self::Elsewhere => "not for this machine",
        }
    }
}

/// The registry at `url`, read.
pub async fn registry(url: &str) -> Result<Vec<Offered>> {
    let body = download(url, REGISTRY_MOST).await?;
    let listed: Value = serde_json::from_slice(&body).context("reading the agents' registry")?;
    if !listed.get("agents").is_some_and(Value::is_array) {
        bail!("the registry has no list of agents");
    }
    let origin = reqwest::Url::parse(url).context("reading the registry's address")?;
    let mut offered = offered(&listed);
    reached_from(&origin, &mut offered);
    Ok(offered)
}

/// A build that a registry elsewhere names on this machine is listed as invalid.
fn reached_from(origin: &reqwest::Url, offered: &mut [Offered]) {
    for agent in offered {
        if let Way::Build { archive, .. } = &agent.way
            && !reqwest::Url::parse(archive)
                .is_ok_and(|archive| check_reached_from(origin, &archive).is_ok())
        {
            agent.way = Way::Invalid("invalid build");
            agent.env.clear();
        }
    }
}

/// What the registry offers, ordered by ID. Only safe directory names can identify an installation.
pub fn offered(listed: &Value) -> Vec<Offered> {
    let key = platform();
    let musl = cfg!(all(target_os = "linux", target_env = "musl"));
    let mut offered: Vec<Offered> = listed
        .get("agents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let id = text(entry, "id").filter(|id| registry_id(id))?;
            let version = text(entry, "version").filter(|v| is_part(v))?;
            let distribution = entry.get("distribution")?;
            let (way, env) = way(distribution, &key, musl);
            Some(Offered {
                id: id.to_owned(),
                name: text(entry, "name").unwrap_or(id).to_owned(),
                version: version.to_owned(),
                way,
                env,
            })
        })
        .collect();
    offered.sort_by(|a, b| a.id.cmp(&b.id));
    offered
}

/// A checked build first, needing nothing else; then npm.
fn way(distribution: &Value, key: &str, musl: bool) -> (Way, BTreeMap<String, String>) {
    let build = distribution.get("binary").and_then(|binary| {
        if musl && let Some(build) = binary.get(format!("{key}-musl")) {
            return Some(build);
        }
        binary.get(key)
    });
    let unavailable = if let Some(build) = build {
        match checked_build(build) {
            Ok(checked) => return checked,
            Err(why) => why,
        }
    } else if distribution.get("uvx").is_some() {
        Way::Uvx
    } else {
        Way::Elsewhere
    };
    let Some(npx) = distribution.get("npx") else {
        return (unavailable, BTreeMap::new());
    };
    if text(npx, "package").and_then(super::package_name).is_none() {
        return (Way::Invalid("invalid npm package"), BTreeMap::new());
    }
    if let Some(env) = super::environment(npx)
        && strings(npx).is_some()
    {
        return (Way::Npm { npx: npx.clone() }, env);
    }
    (Way::Invalid("invalid npm launch settings"), BTreeMap::new())
}

fn checked_build(build: &Value) -> Result<(Way, BTreeMap<String, String>), Way> {
    let invalid = || Way::Invalid("invalid build");
    let sum = text(build, "sha256").ok_or(Way::Unchecked)?;
    if sum.len() != 64 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let archive = text(build, "archive").ok_or_else(invalid)?;
    let url = reqwest::Url::parse(archive).map_err(|_| invalid())?;
    crate::transport::check_download_url(&url).map_err(|_| invalid())?;
    if unsupported_archive(&url.path().to_ascii_lowercase()) {
        return Err(Way::Invalid("unsupported archive"));
    }
    let command = text(build, "cmd").and_then(inside).ok_or_else(invalid)?;
    let args = strings(build).ok_or_else(invalid)?;
    let env = super::environment(build).ok_or_else(invalid)?;
    Ok((
        Way::Build {
            archive: archive.to_owned(),
            sha256: sum.to_ascii_lowercase(),
            command,
            args,
        },
        env,
    ))
}

fn unsupported_archive(name: &str) -> bool {
    [
        ".tar.xz", ".txz", ".tar.zst", ".tar", ".dmg", ".pkg", ".deb", ".rpm",
    ]
    .iter()
    .any(|kind| name.ends_with(kind))
}

pub(super) fn registry_id(id: &str) -> bool {
    is_slug(id) && super::plain_name(id)
}

/// The registry's stable version fits one directory name.
pub(super) fn is_part(version: &str) -> bool {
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

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn regular(path: &Path) -> Result<Option<Vec<u8>>> {
    match metadata(path)? {
        Some(m) if m.is_file() => Ok(Some(super::manifest_bytes(path)?)),
        Some(_) => bail!("invalid installation record"),
        None => Ok(None),
    }
}

fn version_in(manifest: &[u8]) -> Option<String> {
    let record: Value = serde_json::from_slice(manifest).ok()?;
    text(&record, "version")
        .filter(|v| is_part(v))
        .map(str::to_owned)
}

/// Once publication starts, its backup stays until rollback or commit has finished.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        if matches!(metadata(&self.0.join("publishing")), Ok(None))
            && let Err(error) = delete(&self.0)
        {
            eprintln!("could not clean up {}: {error}", self.0.display());
        }
    }
}

/// Finishes an interrupted commit whose manifest and config are visible, or puts its old version back.
fn recover(folder: &Path, scratch: &Path, added: bool) -> Result<()> {
    let marker = scratch.join("publishing");
    let Some(existed) = regular(&marker)? else {
        return Ok(());
    };
    if existed != b"new" && existed != b"existing" {
        bail!("invalid installation recovery record");
    }
    if metadata(folder)?.is_some_and(|m| !m.is_dir()) {
        bail!("the agent's folder must be a directory");
    }
    let before = regular(&scratch.join("before.json"))?;
    let after = regular(&scratch.join("after.json"))?.context("missing prepared manifest")?;
    let version = version_in(&after).context("invalid prepared version")?;
    let kept = folder.join(&version);
    let manifest = folder.join(MANIFEST);
    let current = regular(&manifest)?;
    let staged = scratch.join("build");
    let published = metadata(&staged)?.is_none();
    if added && published && current.as_ref() == Some(&after) {
        if let Some(previous) = before
            .as_deref()
            .and_then(version_in)
            .filter(|v| v != &version)
            && let Err(error) = delete(&folder.join(&previous))
        {
            eprintln!("could not remove the earlier version {previous}: {error}");
        }
    } else {
        if current != before && current.as_ref() != Some(&after) {
            bail!("the installed manifest changed during publication");
        }
        if published {
            fs::rename(&kept, staged).context("recovering the staged version")?;
        }
        let backup = scratch.join("previous");
        if let Some(meta) = metadata(&backup)? {
            if !meta.is_dir() {
                bail!("invalid installation backup");
            }
            fs::rename(backup, &kept).context("restoring the previous version")?;
        }
        if current != before {
            match before {
                Some(bytes) => write_replacing(&manifest, &bytes, 0o600)?,
                None => fs::remove_file(manifest)?,
            }
        }
        if existed == b"new" && metadata(folder)?.is_some() {
            fs::remove_dir(folder)?;
        }
    }
    fs::remove_file(marker)?;
    Ok(())
}

/// Installs one checked registry entry and adds it to the configuration.
pub async fn install(
    agent: &Offered,
    home: &Path,
    npm: Option<&Path>,
    config: &Path,
) -> Result<(Agent, bool)> {
    if !registry_id(&agent.id) || !is_part(&agent.version) {
        bail!("invalid registry agent id or version");
    }
    if let Way::Build { command, .. } = &agent.way
        && command.to_str().and_then(inside).is_none()
    {
        bail!("invalid registry command");
    }
    private_dir(home)?;
    if !home.symlink_metadata()?.is_dir() {
        bail!("the agents folder must be a directory");
    }
    let lock_path = home.join(format!(".{}.lock", agent.id));
    if metadata(&lock_path)?.is_some_and(|m| !m.is_file()) {
        bail!("the install lock must be a regular file");
    }
    let lock = private_file()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    lock.try_lock()
        .context("could not take the agent's install lock")?;
    let configured = load_config(config)?;
    let folder = home.join(&agent.id);
    let partial = home.join(format!(".{}.partial", agent.id));
    if let Some(meta) = metadata(&partial)? {
        if !meta.is_dir() {
            bail!("the install staging folder must be a directory");
        }
        if regular(&partial.join(".telmoni-install"))?.is_some_and(|bytes| bytes.is_empty()) {
            recover(&folder, &partial, configured.agents.contains(&agent.id))?;
            delete(&partial)?;
        } else {
            fs::remove_dir(&partial)
                .context("refusing to replace an unrecognized staging folder")?;
        }
    }
    let old = metadata(&folder)?;
    if old.as_ref().is_some_and(|m| !m.is_dir()) {
        bail!("the agent's folder must be a directory");
    }
    let manifest = folder.join(MANIFEST);
    let previous = regular(&manifest)?;
    let old_version = previous.as_deref().and_then(version_in);
    let kept = folder.join(&agent.version);
    let replacing = metadata(&kept)?;
    if replacing
        .as_ref()
        .is_some_and(|m| !m.is_dir() || old_version.as_ref() != Some(&agent.version))
    {
        bail!("the destination version already exists outside the current installation");
    }
    private_dir(&partial)?;
    let scratch = Scratch(partial);
    private_file()
        .write(true)
        .create_new(true)
        .open(scratch.0.join(".telmoni-install"))?;
    let staging = scratch.0.join("build");
    private_dir(&staging)?;
    let (command, args) = place(agent, &staging, npm).await?;
    if !scratch.0.symlink_metadata()?.is_dir()
        || !home.symlink_metadata()?.is_dir()
        || metadata(&folder)?.is_some_and(|m| !m.is_dir())
        || regular(&manifest)? != previous
    {
        bail!("the installation folder changed while preparing the agent");
    }
    let record = json!({
        "name": agent.name,
        "version": agent.version,
        "command": Path::new(&agent.version).join(&command),
        "args": args,
        "env": agent.env,
    });
    let record = format!("{record}\n");
    if record.len() > super::MANIFEST_MOST {
        bail!("the installed manifest exceeds its size limit");
    }
    if let Some(previous) = &previous {
        write_replacing(&scratch.0.join("before.json"), previous, 0o600)?;
    }
    write_replacing(&scratch.0.join("after.json"), record.as_bytes(), 0o600)?;
    let existed: &[u8] = if old.is_some() { b"existing" } else { b"new" };
    write_replacing(&scratch.0.join("publishing"), existed, 0o600)?;
    let publish = (|| -> Result<bool> {
        private_dir(&folder)?;
        if replacing.is_some() {
            fs::rename(&kept, scratch.0.join("previous"))
                .context("backing up the installed version")?;
        }
        fs::rename(&staging, &kept).context("placing the new version")?;
        write_replacing(&manifest, record.as_bytes(), 0o600)?;
        add_agent(config, &agent.id)
    })();
    if let Err(why) = recover(&folder, &scratch.0, publish.is_ok()) {
        let reason = publish
            .err()
            .map_or_else(|| "the agent was installed".into(), |e| e.to_string());
        bail!(
            "{reason}; completing publication failed: {why}; recovery at {}",
            scratch.0.display()
        );
    }
    let added = publish?;
    Ok((
        Agent {
            id: agent.id.clone(),
            name: agent.name.clone(),
            version: Some(agent.version.clone()),
            command: kept.join(command),
            args,
            env: agent.env.clone(),
            source: Source::Installed,
        },
        added,
    ))
}

/// Puts `agent` in `staging`: the command that starts it, inside `staging`,
/// and its arguments.
async fn place(
    agent: &Offered,
    staging: &Path,
    npm: Option<&Path>,
) -> Result<(PathBuf, Vec<String>)> {
    let (command, args) = match &agent.way {
        Way::Build {
            archive,
            sha256,
            command,
            args,
        } => {
            let scratch = staging.parent().context("missing installation folder")?;
            let downloaded = scratch.join("download");
            let mut file = private_file()
                .write(true)
                .read(true)
                .create_new(true)
                .open(&downloaded)?;
            download_into(archive, BUILD_MOST, &mut file).await?;
            file.rewind()?;
            let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
            let mut reader = io::BufReader::new(&mut file);
            loop {
                let chunk = reader.fill_buf()?;
                if chunk.is_empty() {
                    break;
                }
                hash.update(chunk);
                let read = chunk.len();
                reader.consume(read);
            }
            if hex(hash.finish()) != *sha256 {
                bail!(
                    "the download for {} does not match the registry's checksum; nothing was installed",
                    agent.id
                );
            }
            file.rewind()?;
            unpack(archive, file, staging, command)?;
            (command.clone(), args.clone())
        }
        Way::Npm { npx } => from_package(npx, staging, npm)?,
        Way::Unchecked => bail!(
            "the registry gives no checksum for {}'s build for this machine, so it is not \
             installed unchecked: install it yourself, then telmoni agent add {0} --command <PATH>",
            agent.id
        ),
        Way::Uvx => bail!(
            "{} is a Python package run with uvx, which this CLI does not install: run it \
             with uvx yourself, then telmoni agent add {0} --command <PATH>",
            agent.id
        ),
        Way::Invalid(reason) => bail!("{reason}"),
        Way::Elsewhere => bail!("the registry has no build of {} for this machine", agent.id),
    };
    if !staging.symlink_metadata()?.is_dir()
        || !confined(staging, &staging.join(&command))
        || !is_executable(&staging.join(&command))
    {
        bail!(
            "{}'s build has no program at {}",
            agent.id,
            printable(&command.to_string_lossy())
        );
    }
    Ok((command, args))
}

/// Installs the package `npx` names into `staging` with `npm`: its command,
/// inside `staging`, and arguments.
fn from_package(npx: &Value, staging: &Path, npm: Option<&Path>) -> Result<(PathBuf, Vec<String>)> {
    let Some(npm) = npm else {
        bail!("this agent is installed with npm, which comes with Node.js; it is not on PATH");
    };
    let package = text(npx, "package").unwrap_or_default();
    if super::package_name(package).is_none() {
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
        .context("running npm")?;
    if !ran.success() {
        bail!("npm could not install {}", printable(package));
    }
    let (command, _version, args) =
        from_npm(staging, npx).context("the package installed no program to start")?;
    let command = command
        .strip_prefix(staging)
        .context("the package's program is outside its folder")?
        .to_owned();
    Ok((command, args))
}

const EXPANDED_MOST: u64 = 2 << 30;
const ENTRIES_MOST: usize = 65_536;

/// Archive links are deferred so no entry is ever written through one.
struct Extraction<'a> {
    root: &'a Path,
    left: u64,
    links: Vec<(PathBuf, PathBuf, bool)>,
}

impl Extraction<'_> {
    fn path(&self, name: &Path) -> Result<PathBuf> {
        let mut path = self.root.to_owned();
        for part in name.components() {
            match part {
                Component::CurDir => {}
                Component::Normal(name) if name.to_str().and_then(inside).is_some() => {
                    path.push(name);
                }
                _ => bail!("an archive entry has an invalid path"),
            }
        }
        Ok(path)
    }

    fn file(&mut self, path: &Path, read: &mut impl Read, size: u64, mode: u32) -> Result<()> {
        if size > self.left {
            bail!("the unpacked build exceeds its size limit");
        }
        private_dir(path.parent().context("missing archive folder")?)?;
        let mut out = private_file().write(true).create_new(true).open(path)?;
        let len = io::copy(&mut read.take(size + 1), &mut out)?;
        if len != size {
            bail!("an archive entry does not match its declared size");
        }
        self.left -= len;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if mode & 0o111 != 0 { 0o700 } else { 0o600 };
            out.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        Ok(())
    }

    fn link(&mut self, path: PathBuf, target: &Path, relative: bool) -> Result<()> {
        let mut source = if relative {
            path.parent().context("missing link parent")?.to_owned()
        } else {
            self.root.to_owned()
        };
        for part in target.components() {
            match part {
                Component::CurDir => {}
                Component::Normal(name) if name.to_str().and_then(inside).is_some() => {
                    source.push(name);
                }
                Component::ParentDir if source != self.root => {
                    source.pop();
                }
                _ => bail!("an archive link leaves its folder"),
            }
        }
        private_dir(path.parent().context("missing link parent")?)?;
        self.links.push((path, source, relative));
        Ok(())
    }

    fn finish(self) -> Result<()> {
        #[cfg(unix)]
        for (path, target, symbolic) in &self.links {
            if *symbolic {
                let parent = path.parent().context("missing link parent")?;
                let mut relative = PathBuf::new();
                for _ in parent.strip_prefix(self.root)?.components() {
                    relative.push("..");
                }
                relative.push(target.strip_prefix(self.root)?);
                std::os::unix::fs::symlink(relative, path)?;
            }
        }
        for (path, target, symbolic) in &self.links {
            if cfg!(unix) && *symbolic {
                continue;
            }
            if !target.symlink_metadata()?.is_file() || !confined(self.root, target) {
                bail!("an archive link does not name a file in its folder");
            }
            fs::hard_link(target, path)?;
        }
        if self
            .links
            .iter()
            .any(|(path, _, _)| !confined(self.root, path))
        {
            bail!("an archive link does not resolve inside its folder");
        }
        Ok(())
    }
}

/// Caps the tar stream, including padding and metadata, before indexing its entries.
fn unpack_tar(read: impl Read, scratch: &Path, into: &mut Extraction<'_>) -> Result<()> {
    let mut file = private_file()
        .read(true)
        .write(true)
        .create_new(true)
        .open(scratch.join("archive.tar"))?;
    if io::copy(&mut read.take(EXPANDED_MOST + 1), &mut file)? > EXPANDED_MOST {
        bail!("the unpacked build exceeds its size limit");
    }
    file.rewind()?;
    let mut archive = tar::Archive::new(&mut file);
    for (n, entry) in archive.entries_with_seek()?.raw(true).enumerate() {
        let entry = entry?;
        let kind = entry.header().entry_type();
        if kind.is_gnu_sparse() {
            bail!("unsupported sparse tar entry");
        }
        if n >= ENTRIES_MOST || (!kind.is_file() && entry.size() > 65_536) {
            bail!("the archive exceeds its entry or metadata limit");
        }
    }
    file.rewind()?;
    let mut archive = tar::Archive::new(file);
    for entry in archive.entries_with_seek()? {
        let mut entry = entry?;
        let path = into.path(&entry.path()?)?;
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            private_dir(&path)?;
        } else if kind.is_file() {
            let size = entry.size();
            let mode = entry.header().mode()?;
            into.file(&path, &mut entry, size, mode)?;
        } else if kind.is_symlink() || kind.is_hard_link() {
            let target = entry.link_name()?.context("missing archive link target")?;
            into.link(path, &target, kind.is_symlink())?;
        } else if !kind.is_pax_global_extensions() {
            bail!("unsupported tar entry type");
        }
    }
    Ok(())
}

/// The zip crate reads as many central entries as a ZIP64 end record it would
/// accept declares (disk 0, both counts equal) before `ENTRIES_MOST` applies.
fn zip64_within_limit(file: &mut File) -> Result<()> {
    const MAGIC: &[u8] = b"PK\x06\x06";
    // Through the record's two entry counts, at 24 and 32.
    const RECORD: usize = 40;
    let mut window = Vec::new();
    let mut chunk = vec![0; 1 << 20];
    loop {
        let read = file.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        window.extend_from_slice(chunk.get(..read).unwrap_or_default());
        let complete = window.len().saturating_sub(RECORD - 1);
        for record in window.windows(RECORD) {
            if record.starts_with(MAGIC) {
                let field = |from: usize, len: usize| {
                    let mut bytes = [0; 8];
                    if let (Some(to), Some(read)) =
                        (bytes.get_mut(..len), record.get(from..from + len))
                    {
                        to.copy_from_slice(read);
                    }
                    u64::from_le_bytes(bytes)
                };
                let (disk, on_disk, total) = (field(16, 4), field(24, 8), field(32, 8));
                if disk == 0 && on_disk == total && total > ENTRIES_MOST as u64 {
                    bail!("the archive exceeds its entry limit");
                }
            }
        }
        window.drain(..complete);
    }
    file.rewind()?;
    Ok(())
}

fn unpack_zip(mut file: File, into: &mut Extraction<'_>) -> Result<()> {
    zip64_within_limit(&mut file)?;
    let mut archive = zip::ZipArchive::new(file)?;
    if archive.has_duplicate_names() {
        bail!("the archive has duplicate entry names");
    }
    if archive.len() > ENTRIES_MOST {
        bail!("the archive exceeds its entry limit");
    }
    for n in 0..archive.len() {
        let mut entry = archive.by_index(n)?;
        let path = into.path(
            &entry
                .enclosed_name()
                .context("an archive entry has an invalid path")?,
        )?;
        if entry.is_dir() {
            private_dir(&path)?;
        } else if entry.is_symlink() {
            let mut target = String::new();
            if entry.take(4097).read_to_string(&mut target)? > 4096 {
                bail!("an archive link target is too long");
            }
            into.link(path, Path::new(&target), true)?;
        } else if entry.is_file() {
            let size = entry.size();
            let mode = entry.unix_mode().unwrap_or(0o600);
            into.file(&path, &mut entry, size, mode)?;
        } else {
            bail!("unsupported zip entry type");
        }
    }
    Ok(())
}

fn unpack(archive: &str, mut file: File, into: &Path, command: &Path) -> Result<()> {
    let name = reqwest::Url::parse(archive)?.path().to_ascii_lowercase();
    let mut extraction = Extraction {
        root: into,
        left: EXPANDED_MOST,
        links: Vec::new(),
    };
    let scratch = into.parent().context("missing installation folder")?;
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        unpack_tar(flate2::read::GzDecoder::new(file), scratch, &mut extraction)?;
    } else if name.ends_with(".tar.bz2") || name.ends_with(".tbz2") {
        unpack_tar(bzip2::read::BzDecoder::new(file), scratch, &mut extraction)?;
    } else if name.ends_with(".zip") {
        unpack_zip(file, &mut extraction)?;
    } else if unsupported_archive(&name) {
        bail!("the download is an archive of a kind this CLI does not unpack");
    } else {
        let length = file.metadata()?.len();
        extraction.file(&extraction.path(command)?, &mut file, length, 0o700)?;
    }
    extraction.finish()
}

fn hex(digest: ring::digest::Digest) -> String {
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// Serves each of `files` once, by path, on a loopback port of its own.
    fn serve(files: Vec<(&'static str, Vec<u8>)>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for _ in 0..files.len() {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap() == 1 {
                    request.push(byte[0]);
                }
                let line = String::from_utf8_lossy(&request);
                let path = line.split(' ').nth(1).unwrap_or_default();
                let body = files
                    .iter()
                    .find(|(name, _)| *name == path)
                    .map(|(_, body)| body.clone());
                let (status, body) =
                    body.map_or(("404 Not Found", Vec::new()), |body| ("200 OK", body));
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        address
    }

    fn home(name: &str) -> PathBuf {
        let home =
            std::env::temp_dir().join(format!("telmoni-install-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        home
    }

    /// A `.tar.gz` holding `program` at `path`, executable.
    fn tar_gz(path: &str, program: &[u8]) -> Vec<u8> {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        let mut header = tar::Header::new_gnu();
        header.set_size(program.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, path, program).unwrap();
        tar.into_inner().unwrap().finish().unwrap()
    }

    fn build(archive: String, sha256: String) -> Offered {
        Offered {
            id: "mine".into(),
            name: "Mine".into(),
            version: "1.2.3".into(),
            env: BTreeMap::new(),
            way: Way::Build {
                archive,
                sha256,
                command: "bin/mine".into(),
                args: vec!["acp".into()],
            },
        }
    }

    /// All supported formats produce an executable with only its owner's ordinary permissions.
    #[cfg(unix)]
    #[tokio::test]
    async fn zip_bzip_and_raw_builds_are_installed() {
        use std::os::unix::fs::PermissionsExt;
        let program = b"#!/bin/sh\n";
        let mut zipped = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
        zipped.start_file("bin/mine", options).unwrap();
        zipped.write_all(program).unwrap();
        let zip = zipped.finish().unwrap().into_inner();

        let gz = tar_gz("bin/mine", program);
        let mut bzip = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
        io::copy(&mut flate2::read::GzDecoder::new(&gz[..]), &mut bzip).unwrap();

        for (suffix, bytes) in [
            ("/raw", program.to_vec()),
            ("/program.zip", zip),
            ("/program.tar.bz2", bzip.finish().unwrap()),
        ] {
            let sha = hex(ring::digest::digest(&ring::digest::SHA256, &bytes));
            let address = serve(vec![(suffix, bytes)]);
            let home = home("formats");
            let (agent, _) = install(
                &build(format!("{address}{suffix}"), sha),
                &home,
                None,
                &home.join("config.json"),
            )
            .await
            .unwrap();
            assert_eq!(fs::read(&agent.command).unwrap(), program);
            assert_eq!(
                agent.command.metadata().unwrap().permissions().mode() & 0o7777,
                0o700
            );
            delete(&home).unwrap();
        }
    }

    /// A remote registry cannot list a build served from this machine; a local one can.
    #[test]
    fn a_remote_registry_cannot_name_a_build_here() {
        let url = |text: &str| reqwest::Url::parse(text).unwrap();
        let (remote, local) = (
            "https://cdn.example.com/r.json",
            "http://127.0.0.1:8/r.json",
        );
        for (origin, archive, kept) in [
            (remote, "http://127.0.0.1:9/b.tar.gz", false),
            (remote, "https://localhost/b.tar.gz", false),
            (remote, "https://cdn.example.com/b.tar.gz", true),
            (local, "http://127.0.0.1:9/b.tar.gz", true),
        ] {
            let mut offered = [build(archive.to_owned(), "0".repeat(64))];
            reached_from(&url(origin), &mut offered);
            let listed = matches!(offered[0].way, Way::Build { .. });
            assert_eq!(listed, kept, "{origin} -> {archive}");
        }
    }

    /// A ZIP64 end record declaring more entries than the limit is refused before the archive is read.
    #[test]
    fn a_zip64_record_over_the_entry_limit_is_refused_first() {
        let home = home("zip64");
        private_dir(&home).unwrap();
        let record = |disk: u32, on_disk: u64, count: u64| {
            let mut bytes = b"PK\x06\x06".to_vec();
            bytes.extend([0; 12]);
            bytes.extend(disk.to_le_bytes());
            bytes.extend([0; 4]);
            bytes.extend(on_disk.to_le_bytes());
            bytes.extend(count.to_le_bytes());
            bytes.extend([0; 16]);
            bytes
        };
        let over = ENTRIES_MOST as u64 + 1;
        for ((disk, on_disk, count), padding, refused) in [
            ((0, over, over), 0, true),
            // Split across two reads, the record is still found.
            ((0, 70_000, 70_000), (1 << 20) - 10, true),
            ((0, 65_536, 65_536), 5, false),
            // The signature by chance in compressed data is no record the crate reads.
            ((7, over, over), 0, false),
            ((0, 1, over), 0, false),
        ] {
            let path = home.join("archive.zip");
            let mut bytes = vec![b'x'; padding];
            bytes.extend(record(disk, on_disk, count));
            fs::write(&path, bytes).unwrap();
            let mut file = File::open(&path).unwrap();
            let checked = zip64_within_limit(&mut file);
            assert_eq!(checked.is_err(), refused, "{count} after {padding}");
            if !refused {
                assert_eq!(file.stream_position().unwrap(), 0);
            }
        }
        fs::write(home.join("archive.zip"), record(0, 70_000, 70_000)).unwrap();
        let file = File::open(home.join("archive.zip")).unwrap();
        let mut into = Extraction {
            root: &home,
            left: EXPANDED_MOST,
            links: Vec::new(),
        };
        let error = unpack_zip(file, &mut into).unwrap_err();
        assert!(error.to_string().contains("entry limit"), "{error}");
        delete(&home).unwrap();
    }

    /// A config write that fails after placing a same-version reinstall restores the working installation.
    #[tokio::test]
    async fn a_failed_reinstall_preserves_the_previous_program_and_manifest() {
        let home = home("rollback");
        let old = home.join("mine/1.2.3");
        private_dir(&old).unwrap();
        let manifest = home.join("mine").join(MANIFEST);
        let before = br#"{"version":"1.2.3","command":"1.2.3/old"}"#;
        fs::write(&manifest, before).unwrap();
        fs::write(old.join("old"), "previous program").unwrap();
        let config = home.join("config.json");
        fs::write(&config, "{}").unwrap();
        let blocked = home.join(format!(".config.json.{}.tmp", std::process::id()));
        private_dir(&blocked).unwrap();
        let bytes = b"replacement".to_vec();
        let sha = hex(ring::digest::digest(&ring::digest::SHA256, &bytes));
        let address = serve(vec![("/raw", bytes)]);
        let failure = install(&build(format!("{address}/raw"), sha), &home, None, &config)
            .await
            .unwrap_err();
        assert!(
            failure.to_string().contains(&blocked.display().to_string()),
            "{failure}"
        );
        assert_eq!(fs::read_to_string(&config).unwrap(), "{}");
        assert_eq!(fs::read(manifest).unwrap(), before);
        assert_eq!(
            fs::read_to_string(old.join("old")).unwrap(),
            "previous program"
        );
        assert!(!old.join("bin/mine").exists());
        assert!(
            !fs::read_dir(&home)
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().contains(".partial"))
        );
        delete(&home).unwrap();
    }

    /// Retrying an interrupted publication keeps only the manifest, version and config that belong together.
    #[test]
    fn a_retry_resolves_an_interrupted_publication() {
        for added in [false, true] {
            let home = home("interrupted");
            let folder = home.join("mine");
            let scratch = home.join(".mine.partial");
            let version = folder.join("1.2.3");
            private_dir(&version).unwrap();
            private_dir(&scratch.join("previous")).unwrap();
            fs::write(version.join("program"), "updated").unwrap();
            fs::write(scratch.join("previous/program"), "previous").unwrap();
            let before = br#"{"version":"1.2.3","name":"previous"}"#;
            let after = br#"{"version":"1.2.3","name":"updated"}"#;
            fs::write(folder.join(MANIFEST), after).unwrap();
            fs::write(scratch.join("after.json"), after).unwrap();
            fs::write(scratch.join("before.json"), before).unwrap();
            fs::write(scratch.join("publishing"), b"existing").unwrap();
            recover(&folder, &scratch, added).unwrap();
            assert_eq!(
                fs::read(folder.join(MANIFEST)).unwrap(),
                if added { &after[..] } else { &before[..] }
            );
            assert_eq!(
                fs::read_to_string(version.join("program")).unwrap(),
                if added { "updated" } else { "previous" }
            );
            assert!(!scratch.join("publishing").exists());
            delete(&home).unwrap();
        }
    }

    /// A second installer for the same id cannot disturb an install in progress.
    #[tokio::test]
    async fn a_busy_install_is_left_alone() {
        let home = home("busy");
        private_dir(&home).unwrap();
        let lock = private_file()
            .read(true)
            .write(true)
            .create_new(true)
            .open(home.join(".mine.lock"))
            .unwrap();
        lock.lock().unwrap();
        let failure = install(
            &build(String::new(), String::new()),
            &home,
            None,
            &home.join("config.json"),
        )
        .await
        .unwrap_err();
        assert!(failure.to_string().contains("lock"), "{failure}");
        assert!(!home.join("mine").exists());
        drop(lock);
        delete(&home).unwrap();
    }

    /// Commands, version names and links accepted for installation stay under the agent's own folder.
    #[cfg(unix)]
    #[test]
    fn only_internal_commands_and_links_are_accepted() {
        use std::os::unix::fs::symlink;
        let home = home("boundaries");
        let version = home.join("mine/1.0.0");
        private_dir(&version).unwrap();
        let mut extraction = Extraction {
            root: &version,
            left: 3,
            links: Vec::new(),
        };
        assert!(extraction.path(Path::new("../other")).is_err());
        assert!(
            extraction
                .link(version.join("link"), Path::new("../other"), true)
                .is_err()
        );
        assert!(
            extraction
                .file(&version.join("large"), &mut &b"four"[..], 4, 0o755)
                .is_err()
        );
        assert!(!is_part("1.0.0/") && !is_part(MANIFEST));
        extraction
            .file(&version.join("program"), &mut &b"abc"[..], 3, 0o6755)
            .unwrap();
        extraction
            .link(version.join("launcher"), Path::new("program"), true)
            .unwrap();
        extraction.finish().unwrap();
        let manifest = home.join("mine").join(MANIFEST);
        fs::write(
            &manifest,
            r#"{"version":"1.0.0","command":"1.0.0/launcher"}"#,
        )
        .unwrap();
        assert_eq!(super::super::installed_in(&home).len(), 1);
        fs::remove_file(version.join("launcher")).unwrap();
        let outside = home.join("outside");
        fs::rename(version.join("program"), &outside).unwrap();
        symlink(outside, version.join("launcher")).unwrap();
        assert!(super::super::installed_in(&home).is_empty());
        delete(&home).unwrap();
    }

    /// A linked install directory or manifest must be refused before placing a build.
    #[cfg(unix)]
    #[tokio::test]
    async fn linked_install_locations_are_refused() {
        use std::os::unix::fs::symlink;
        let scratch = home("linked-locations");
        let agents = scratch.join("agents");
        private_dir(&agents).unwrap();
        let folder = agents.join("mine");
        let other = scratch.join("other");
        private_dir(&other).unwrap();
        symlink(&other, &folder).unwrap();
        let entry = build(String::new(), String::new());
        let config = scratch.join("config.json");
        let error = install(&entry, &agents, None, &config).await.unwrap_err();
        assert!(error.to_string().contains("folder must be a directory"));
        assert!(other.read_dir().unwrap().next().is_none());
        fs::remove_file(&folder).unwrap();
        private_dir(&folder).unwrap();
        let original = other.join("note");
        fs::write(&original, "keep").unwrap();
        symlink(&original, folder.join(MANIFEST)).unwrap();
        let error = install(&entry, &agents, None, &config).await.unwrap_err();
        assert!(error.to_string().contains("invalid installation record"));
        assert_eq!(fs::read_to_string(original).unwrap(), "keep");
        delete(&scratch).unwrap();
    }

    /// A build that matches its checksum is unpacked, recorded and found by a scan; an earlier version goes.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_checked_build_is_installed_and_found() {
        let archive = tar_gz("bin/mine", b"#!/bin/sh\n");
        let sum = hex(ring::digest::digest(&ring::digest::SHA256, &archive));
        let address = serve(vec![("/mine.tar.gz", archive)]);
        let home = home("build");
        std::fs::create_dir_all(home.join("mine/1.0.0")).unwrap();
        fs::write(home.join("mine/agent.json"), r#"{"version":"1.0.0"}"#).unwrap();
        let (agent, added) = install(
            &build(format!("{address}/mine.tar.gz"), sum),
            &home,
            None,
            &home.join("config.json"),
        )
        .await
        .unwrap();
        assert!(added);
        assert_eq!(agent.command, home.join("mine/1.2.3/bin/mine"));
        assert!(!home.join("mine/1.0.0").exists());
        let found = super::super::installed_in(&home);
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(found, vec![agent]);
    }

    /// A download that does not match the registry's checksum leaves nothing behind.
    #[tokio::test]
    async fn a_build_off_its_checksum_is_refused() {
        let archive = tar_gz("bin/mine", b"#!/bin/sh\n");
        let address = serve(vec![("/mine.tar.gz", archive)]);
        let home = home("sum");
        let refused = install(
            &build(format!("{address}/mine.tar.gz"), "0".repeat(64)),
            &home,
            None,
            &home.join("config.json"),
        )
        .await
        .unwrap_err();
        assert!(format!("{refused:#}").contains("checksum"), "{refused:#}");
        assert!(!home.join("mine").exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The selected distribution supplies its own environment and arguments.
    #[test]
    fn registry_launch_settings_follow_the_selected_platform() {
        let target = |name: &str| {
            json!({
                "cmd":name, "archive":format!("https://example.com/{name}"), "sha256":"af".repeat(32),
                "env":{"AGENT_TARGET":name}, "args":["acp"]
            })
        };
        let mut distribution = json!({"binary":{
            "linux-x86_64":target("native"), "linux-x86_64-musl":target("musl")
        }});
        for (musl, name) in [(true, "musl"), (false, "native")] {
            let (way, env) = way(&distribution, "linux-x86_64", musl);
            assert!(
                matches!(way, Way::Build {command, args, ..} if command == Path::new(name) && args == ["acp"])
            );
            assert_eq!(env.get("AGENT_TARGET").map(String::as_str), Some(name));
        }
        distribution["binary"]
            .as_object_mut()
            .unwrap()
            .remove("linux-x86_64-musl");
        assert!(
            matches!(way(&distribution, "linux-x86_64", true).0, Way::Build {command,..} if command == Path::new("native"))
        );
        distribution["binary"]["linux-x86_64"]["archive"] = "https://example.com/disk.dmg".into();
        assert_eq!(
            way(&distribution, "linux-x86_64", false).0.label(),
            "unsupported archive"
        );
    }

    /// Unusable binaries yield to npm, and malformed npm metadata is never offered for installation.
    #[test]
    fn catalog_rejects_unusable_downloads_and_npm_settings() {
        let mut distribution = json!({
            "binary":{"linux-x86_64":{"cmd":"agent", "archive":"http://example.com/agent",
                "sha256":"af".repeat(32)}},
            "npx":{"package":"agent@next", "env":{"FROM_NPM":"yes"}}
        });
        let selected = |d: &Value| way(d, "linux-x86_64", false);
        let (way, env) = selected(&distribution);
        assert_eq!(way.label(), "npm");
        assert_eq!(env.get("FROM_NPM").map(String::as_str), Some("yes"));
        distribution["npx"]["args"] = json!(["valid", null]);
        assert_eq!(
            selected(&distribution).0.label(),
            "invalid npm launch settings"
        );
        distribution["npx"]["args"] = json!(["acp"]);
        distribution["npx"]["env"] = json!({"INVALID=NAME":"value"});
        assert_eq!(
            selected(&distribution).0.label(),
            "invalid npm launch settings"
        );
        distribution["npx"]["package"] = "./local/agent".into();
        assert_eq!(selected(&distribution).0.label(), "invalid npm package");
        distribution.as_object_mut().unwrap().remove("npx");
        assert_eq!(selected(&distribution).0.label(), "invalid build");
    }

    /// npm receives one registry package in its private prefix and leaves a runnable manifest.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_npm_install_uses_its_staging_folder_and_records_its_launch() {
        use std::os::unix::fs::PermissionsExt;
        let root = home("npm");
        fs::create_dir_all(&root).unwrap();
        let npm = root.join("npm");
        fs::write(
            &npm,
            r#"#!/bin/sh
set -eu
test "$#" -eq 8
test "$1" = install
test "$2" = --prefix
test "$3" -ef .
test "$4" = --no-save
test "$5" = --no-audit
test "$6" = --no-fund
test "$7" = --
test "$8" = @scope/fixture@1.0.0
mkdir -p node_modules/@scope/fixture node_modules/.bin
echo '{"bin":{"fixture":"run"},"version":"1.0.0"}' > node_modules/@scope/fixture/package.json
echo '#!/bin/sh' > node_modules/@scope/fixture/run
chmod +x node_modules/@scope/fixture/run
ln -s ../@scope/fixture/run node_modules/.bin/fixture
"#,
        )
        .unwrap();
        fs::set_permissions(&npm, fs::Permissions::from_mode(0o700)).unwrap();
        let mut entries = offered(&json!({"agents":[{"id":"fixture","version":"1.0.0",
            "distribution":{"npx":{"package":"@scope/fixture@1.0.0","args":["acp"],
            "env":{"TELMONI_NPM_FIXTURE_ENV":"yes"}}}}]}));
        let agent = entries.pop().unwrap();
        let agents = root.join("agents");
        let config = root.join("config.json");
        let (placed, added) = install(&agent, &agents, Some(&npm), &config).await.unwrap();
        assert!(added);
        assert_eq!(placed.args, ["acp"]);
        assert_eq!(
            placed
                .env
                .get("TELMONI_NPM_FIXTURE_ENV")
                .map(String::as_str),
            Some("yes")
        );
        assert_eq!(
            placed.command,
            agents.join("fixture/1.0.0/node_modules/.bin/fixture")
        );
        assert_eq!(super::super::installed_in(&agents), [placed]);
        fs::remove_dir_all(root).unwrap();
    }

    /// An entry that would lead outside its folder, or has no checksum, is never installed from a build.
    #[test]
    fn the_registry_is_read_warily() {
        let here = platform();
        let listed = json!({ "agents": [
            { "id": "good", "version": "1.0.0", "distribution": { "binary": { here.clone(): {
                "archive": "https://example.com/a.tar.gz", "cmd": "./a", "sha256": "AB".repeat(32) } } } },
            { "id": "escape", "version": "1.0.0", "distribution": { "binary": { here.clone(): {
                "archive": "https://example.com/a.tar.gz", "cmd": "../a", "sha256": "ab".repeat(32) } } } },
            { "id": "bare", "version": "1.0.0", "distribution": { "binary": { here.clone(): {
                "archive": "https://example.com/a.tar.gz", "cmd": "./a" } } } },
            { "id": "both", "version": "1.0.0", "distribution": {
                "binary": { here: { "archive": "https://example.com/a.tar.gz", "cmd": "./a" } },
                "npx": { "package": "both@1.0.0" } } },
            { "id": "python", "version": "1.0.0", "distribution": { "uvx": { "package": "python==1.0.0" } } },
            { "id": "../up", "version": "1.0.0", "distribution": {} },
            { "id": "con", "version": "1.0.0", "distribution": {} },
            { "id": "long", "version": format!("1.0.{}", "1".repeat(252)), "distribution": {} },
            { "id": "dots", "version": "../1", "distribution": {} },
        ] });
        let ways: Vec<_> = offered(&listed)
            .into_iter()
            .map(|agent| (agent.id, agent.way.label()))
            .collect();
        assert_eq!(
            ways,
            [
                ("bare".to_owned(), "no checksum"),
                ("both".to_owned(), "npm"),
                ("escape".to_owned(), "invalid build"),
                ("good".to_owned(), "download"),
                ("python".to_owned(), "uvx only"),
            ]
        );
    }
}
