//! `agent install`: an agent from the protocol's registry, put in this CLI's
//! own folder, so no editor has to have installed it first.

use std::fs;
use std::io::{self, BufRead, Seek};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::archive::unpack;
use super::npm::{NPM_MISSING, from_package};
pub use super::registry::{REGISTRY, offered, registry};
use super::scan::installed;
pub use super::types::{Offered, Way};
use super::{Agent, MANIFEST, confined, inside, is_executable, is_part, registry_id, shown};
use crate::config::{add_agent, load_config};
use crate::storage::{
    delete_tree, io_step, private_dir, private_file, remove_stale_siblings, write_replacing,
};
use crate::text;
use crate::transport::download_into;

/// The largest build downloaded.
const BUILD_MOST: usize = 1 << 30;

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
            && let Err(error) = delete_tree(&self.0)
        {
            eprintln!(
                "could not clean up {}: {error}",
                shown(&self.0.to_string_lossy())
            );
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
            && let Err(error) = delete_tree(&folder.join(&previous))
        {
            eprintln!("could not remove the earlier version {previous}: {error}");
        }
    } else {
        if current != before && current.as_ref() != Some(&after) {
            bail!("the installed manifest changed during publication");
        }
        if published {
            fs::rename(&kept, staged)
                .map_err(|why| io_step("recovering the staged version from", &kept, why))?;
        }
        let backup = scratch.join("previous");
        if let Some(meta) = metadata(&backup)? {
            if !meta.is_dir() {
                bail!("invalid installation backup");
            }
            fs::rename(backup, &kept)
                .map_err(|why| io_step("restoring the previous version to", &kept, why))?;
        }
        if current != before {
            match before {
                Some(bytes) => write_replacing(&manifest, &bytes, 0o600)?,
                None => fs::remove_file(&manifest)?,
            }
        }
        // A manifest write that was killed leaves its temporary file behind.
        remove_stale_siblings(&manifest);
        if existed == b"new" && metadata(folder)?.is_some() {
            fs::remove_dir(folder)?;
        }
    }
    fs::remove_file(marker)?;
    Ok(())
}

/// Refuses what this CLI cannot install here before anything is written.
fn installable(agent: &Offered, npm: Option<&Path>) -> Result<()> {
    let id = &agent.id;
    match &agent.way {
        Way::Build { .. } => Ok(()),
        Way::Npm { .. } if npm.is_some() => Ok(()),
        Way::Npm { .. } => bail!(NPM_MISSING),
        Way::Unchecked => bail!(
            "the registry gives no checksum for {id}'s build for this machine, so it is not \
             installed unchecked: install it yourself, then telmoni agent add {id} --command <PATH>"
        ),
        Way::Uvx => bail!(
            "{id} is a Python package run with uvx, which this CLI does not install: run it \
             with uvx yourself, then telmoni agent add {id} --command <PATH>"
        ),
        Way::Invalid(reason) => bail!("{reason}"),
        Way::Elsewhere => bail!("the registry has no build of {id} for this machine"),
    }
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
    installable(agent, npm)?;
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
            let ready =
                configured.agents.contains(&agent.id) && installed(&folder, &agent.id).is_some();
            recover(&folder, &partial, ready)?;
            delete_tree(&partial)?;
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
    let publish = (|| -> Result<(Agent, bool)> {
        private_dir(&folder)?;
        if replacing.is_some() {
            fs::rename(&kept, scratch.0.join("previous"))
                .map_err(|why| io_step("backing up the installed version at", &kept, why))?;
        }
        fs::rename(&staging, &kept)
            .map_err(|why| io_step("placing the new version at", &kept, why))?;
        write_replacing(&manifest, record.as_bytes(), 0o600)?;
        // An absolute npm link into staging can break when the version moves.
        let placed = installed(&folder, &agent.id).with_context(|| {
            format!(
                "{}'s installation has no program at {}",
                agent.id,
                shown(&command.to_string_lossy())
            )
        })?;
        Ok((placed, add_agent(config, &agent.id)?))
    })();
    if let Err(why) = recover(&folder, &scratch.0, publish.is_ok()) {
        let reason = publish
            .err()
            .map_or_else(|| "the agent was installed".into(), |e| e.to_string());
        bail!(
            "{reason}; completing publication failed: {why}; recovery at {}",
            shown(&scratch.0.to_string_lossy())
        );
    }
    publish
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
        // `installable` turned every other way away before anything was written.
        _ => bail!("{} cannot be installed here", agent.id),
    };
    if !staging.symlink_metadata()?.is_dir()
        || !confined(staging, &staging.join(&command))
        || !is_executable(&staging.join(&command))
    {
        bail!(
            "{}'s build has no program at {}",
            agent.id,
            shown(&command.to_string_lossy())
        );
    }
    Ok((command, args))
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
    use std::collections::BTreeMap;
    use std::io::{Read, Write};

    use super::*;
    use crate::agents::home;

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
    async fn zip_bzip_tar_and_raw_builds_are_installed() {
        use std::os::unix::fs::PermissionsExt;
        let program = b"#!/bin/sh\n";
        let mut zipped = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
        zipped.start_file("bin/mine", options).unwrap();
        zipped.write_all(program).unwrap();
        let zip = zipped.finish().unwrap().into_inner();

        let gz = tar_gz("bin/mine", program);
        let mut tar = Vec::new();
        flate2::read::GzDecoder::new(&gz[..])
            .read_to_end(&mut tar)
            .unwrap();
        let (mut gzip, mut bzip) = (Vec::new(), Vec::new());
        // Parallel compressors may split one tar across several compressed members.
        let (header, rest) = tar.split_at(512);
        for part in [header, rest] {
            flate2::read::GzEncoder::new(part, flate2::Compression::fast())
                .read_to_end(&mut gzip)
                .unwrap();
            bzip2::read::BzEncoder::new(part, bzip2::Compression::fast())
                .read_to_end(&mut bzip)
                .unwrap();
        }

        for (suffix, bytes) in [
            ("/raw", program.to_vec()),
            ("/program.zip", zip),
            ("/program.tar", tar),
            ("/program.tar.gz", gzip),
            ("/program.tar.bz2", bzip),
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
            delete_tree(&home).unwrap();
        }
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
        delete_tree(&home).unwrap();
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
            delete_tree(&home).unwrap();
        }
    }

    /// A retry rolls back a first install whose manifest write was killed, temporary file and all.
    #[test]
    fn a_retry_clears_a_manifest_write_cut_short() {
        let home = home("cut-short");
        let folder = home.join("mine");
        let scratch = home.join(".mine.partial");
        private_dir(&folder.join("1.2.3")).unwrap();
        private_dir(&scratch).unwrap();
        fs::write(folder.join("1.2.3/program"), "new").unwrap();
        fs::write(folder.join(format!(".{MANIFEST}.4242.tmp")), "{").unwrap();
        fs::write(scratch.join("after.json"), br#"{"version":"1.2.3"}"#).unwrap();
        fs::write(scratch.join("publishing"), b"new").unwrap();
        recover(&folder, &scratch, false).unwrap();
        assert!(!folder.exists());
        assert_eq!(
            fs::read_to_string(scratch.join("build/program")).unwrap(),
            "new"
        );
        assert!(!scratch.join("publishing").exists());
        delete_tree(&home).unwrap();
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
        delete_tree(&home).unwrap();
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
        delete_tree(&scratch).unwrap();
    }

    /// Upgrades and reinstalls publish the checked program while keeping one configured ID.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_checked_build_is_installed_and_found() {
        let home = home("build");
        let config = home.join("config.json");
        std::fs::create_dir_all(home.join("mine/1.0.0")).unwrap();
        fs::write(home.join("mine/agent.json"), r#"{"version":"1.0.0"}"#).unwrap();

        for (program, first) in [("#!/bin/sh\n", true), ("#!/bin/sh\nexit 0\n", false)] {
            let archive = tar_gz("bin/mine", program.as_bytes());
            let sum = hex(ring::digest::digest(&ring::digest::SHA256, &archive));
            let address = serve(vec![("/mine.tar.gz", archive)]);
            let (agent, added) = install(
                &build(format!("{address}/mine.tar.gz"), sum),
                &home,
                None,
                &config,
            )
            .await
            .unwrap();
            assert_eq!(added, first);
            assert_eq!(agent.command, home.join("mine/1.2.3/bin/mine"));
            assert_eq!(fs::read_to_string(&agent.command).unwrap(), program);
            assert_eq!(crate::agents::scan::installed_in(&home), [agent]);
            assert_eq!(load_config(&config).unwrap().agents, ["mine"]);
            assert!(!home.join("mine/1.0.0").exists());
            assert!(!home.join(".mine.partial").exists());
        }
        delete_tree(&home).unwrap();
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
        assert!(!home.join(".mine.partial").exists());
        assert!(!home.join("config.json").exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    /// What cannot be installed here is refused before anything is written.
    #[tokio::test]
    async fn a_refused_way_touches_nothing() {
        let home = home("refused");
        for way in [
            Way::Npm {
                npx: json!({"package": "fixture@1.0.0"}),
            },
            Way::Unchecked,
            Way::Uvx,
            Way::Invalid("invalid build"),
            Way::Elsewhere,
        ] {
            let agent = Offered {
                way,
                ..build(String::new(), String::new())
            };
            let refused = install(&agent, &home, None, &home.join("config.json")).await;
            assert!(refused.is_err(), "{:?}", agent.way);
            assert!(!home.exists(), "{:?}", agent.way);
        }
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
target=../@scope/fixture/run
if test -f "$0.absolute"; then target="$3/node_modules/@scope/fixture/run"; fi
ln -s "$target" node_modules/.bin/fixture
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
        assert_eq!(
            crate::agents::scan::installed_in(&agents),
            std::slice::from_ref(&placed)
        );

        // An absolute link works in staging but breaks when the version moves.
        fs::write(root.join("npm.absolute"), "").unwrap();
        let failure = install(&agent, &agents, Some(&npm), &config)
            .await
            .unwrap_err();
        assert!(failure.to_string().contains("no program"), "{failure}");
        assert!(!agents.join(".fixture.partial").exists());
        assert_eq!(
            fs::read_link(&placed.command).unwrap(),
            Path::new("../@scope/fixture/run")
        );
        assert_eq!(crate::agents::scan::installed_in(&agents), [placed]);
        fs::remove_dir_all(root).unwrap();
    }
}
