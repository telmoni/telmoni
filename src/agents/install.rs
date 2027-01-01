//! Installing a release from the ACP Registry after confirmation.

use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail, ensure};
use aws_lc_rs::digest;

use super::registry::{Entry, Plan, SourcePackage, packed};
use super::{Installation, Roots, is_executable, npm_command};
use crate::text::printable;

/// The caller shows the selected release and decides whether to proceed.
pub trait Confirmation {
    fn confirm(&mut self, entry: &Entry, plan: &Plan, home: &Path) -> Result<bool>;

    /// Called under the install lock just before fetching the package.
    fn starting(&mut self, _source: &SourcePackage) -> Result<()> {
        Ok(())
    }
}

/// Lets go of an install's lock as the install ends. ⚠ Closing the file
/// would not: a program another thread is just starting has it open too,
/// until it has started, and the lock is held for as long.
struct Unlocks<'a>(&'a fs::File);

impl Drop for Unlocks<'_> {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Check the tools first, then install exactly the plan the caller confirmed.
/// A successful install is visible to [`Roots::installed_agent`] and the next
/// offline scan. The caller decides whether to add it to a chat.
pub fn install<R: Read>(
    entry: &Entry,
    roots: &Roots,
    mut confirmation: impl Confirmation,
    fetch: impl FnOnce(&str) -> Result<R>,
) -> Result<()> {
    roots.check_install_root()?;
    let plan = entry
        .plan()
        .with_context(|| format!("Telmoni cannot install {} here", entry.id))?;
    let id = &entry.id;
    let version = &entry.version;
    let home = roots.installed.join(id);
    let tools = tools(roots);
    // What it takes to install it is known before anybody is asked.
    match &plan.source {
        SourcePackage::Binary { url, .. } => drop(unpacker(&tools, url, b"")?),
        SourcePackage::Npm(_) => drop(manager(roots, "npm", Path::new("/"))?),
        SourcePackage::Python(_) => drop(manager(roots, "uv", Path::new("/"))?),
    }
    ensure!(
        confirmation.confirm(entry, &plan, &home)?,
        "not confirmed: nothing was installed"
    );

    roots.ensure_directory()?;
    // Held until this returns, and let go of by the system if it never does.
    let lock = fs::File::create(roots.installed.join(format!("{id}.lock")))
        .with_context(|| format!("could not install {id}"))?;
    ensure!(lock.try_lock().is_ok(), "{id} is already being installed");
    let _held = Unlocks(&lock);
    // Another install can have ended while this one asked.
    ensure!(
        roots.installed_agent(id).is_none(),
        "{id} is already installed"
    );
    // ⚠ With the lock held and no agent that starts in it, what is there is
    // left of an install that was cut short.
    if home.symlink_metadata().is_ok() {
        fs::remove_dir_all(&home)
            .with_context(|| format!("could not clear {} for {id}", home.display()))?;
    }
    // Python launchers embed the absolute path, so publish the manifest last
    // instead of moving the directory.
    fs::create_dir(&home)
        .with_context(|| format!("could not create {} for {id}", home.display()))?;
    let result = (|| -> Result<()> {
        let payload = home.join("package");
        fs::create_dir(&payload)?;
        confirmation.starting(&plan.source)?;
        let command = match plan.source {
            SourcePackage::Binary {
                url,
                sha256,
                command,
            } => binary(&payload, &tools, &url, &command, &sha256, fetch(&url)?)?,
            SourcePackage::Npm(name) => npm(&payload, roots, &name, version)?,
            SourcePackage::Python(name) => python(&payload, roots, &name, version)?,
        };
        runs_in(&payload, &command)?;
        let installed = Installation {
            name: entry.name.clone(),
            version: version.clone(),
            command: command.strip_prefix(&home)?.to_owned(),
            args: plan.launch.args,
            env: plan.launch.env,
        };
        let next = home.join("agent.json.new");
        fs::write(&next, serde_json::to_vec_pretty(&installed)?)?;
        fs::rename(next, home.join("agent.json"))?;
        Ok(())
    })();
    if let Err(why) = result {
        let _ = fs::remove_dir_all(&home);
        return Err(why);
    }
    Ok(())
}

fn binary(
    payload: &Path,
    tools: &[PathBuf],
    url: &str,
    command: &Path,
    sha256: &str,
    mut body: impl Read,
) -> Result<PathBuf> {
    let download = payload.with_file_name("download");
    let mut file = fs::File::create_new(&download)?;
    let mut digest = digest::Context::new(&digest::SHA256);
    let mut buffer = [0; 65536];
    loop {
        let n = body.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
        file.write_all(&buffer[..n])?;
    }
    drop(file);
    let hash = digest.finish();
    let matches = hash
        .as_ref()
        .iter()
        .enumerate()
        .all(|(i, byte)| u8::from_str_radix(&sha256[2 * i..2 * i + 2], 16) == Ok(*byte));
    ensure!(matches, "SHA-256 mismatch. Nothing was installed");
    let target = payload.join(command);
    let mut head = Vec::new();
    fs::File::open(&download)?.take(4).read_to_end(&mut head)?;
    if let Some(mut unpack) = unpacker(tools, url, &head)? {
        run(unpack.current_dir(payload).arg(&download))?;
        fs::remove_file(download)?;
    } else {
        fs::create_dir_all(target.parent().context("missing program directory")?)?;
        fs::rename(download, &target)?;
    }
    Ok(target)
}

/// Where a program that unpacks a build is looked for: the system's own come
/// first.
fn tools(roots: &Roots) -> Vec<PathBuf> {
    let system = ["/usr/bin", "/bin"].map(PathBuf::from);
    system
        .into_iter()
        .chain(roots.search_path().cloned())
        .collect()
}

/// What unpacks the build at `url`, given its file: none where that is the
/// program itself. It is known by its name, or once it is here by how it
/// begins, `head`, since an address need not name it.
fn unpacker(tools: &[PathBuf], url: &str, head: &[u8]) -> Result<Option<Command>> {
    let (tar, zip) = packed(url);
    let zip = zip || head.starts_with(b"PK\x03\x04");
    if !zip && !tar && !head.starts_with(b"\x1f\x8b") && !head.starts_with(b"BZh") {
        return Ok(None);
    }
    let there = |name: &str| {
        let mut places = tools.iter().map(|dir| dir.join(name));
        places.find(|program| is_executable(program))
    };
    // GNU tar takes no zip.
    let (other, flag) = if zip { ("unzip", "-q") } else { ("tar", "-xf") };
    let (program, flag) = there("bsdtar")
        .map(|program| (program, "-xf"))
        .or_else(|| Some((there(other)?, flag)))
        .with_context(|| format!("its build needs bsdtar or {other} to unpack it: install one"))?;
    let mut unpack = Command::new(program);
    unpack.env_remove("TAR_OPTIONS").arg(flag);
    Ok(Some(unpack))
}

/// Checks that `program` is one inside `payload`, and lets its owner run it:
/// not every archive keeps a mark that it runs. ⚠ Looked at where a link
/// leads, so that nothing outside is started or changed.
fn runs_in(payload: &Path, program: &Path) -> Result<()> {
    let real = program
        .canonicalize()
        .with_context(|| format!("the package has no {}", program.display()))?;
    ensure!(
        real.starts_with(payload.canonicalize()?) && real.is_file(),
        "the package's program is not in it"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&real)?.permissions().mode();
        fs::set_permissions(&real, fs::Permissions::from_mode(mode | 0o700))?;
    }
    Ok(())
}

fn manager(roots: &Roots, name: &str, cwd: &Path) -> Result<Command> {
    let path = roots
        .find_program(name)
        .with_context(|| format!("install {name} and put it on PATH first"))?;
    let mut command = Command::new(path);
    command
        .current_dir(cwd)
        .env("PATH", std::env::join_paths(roots.search_path())?);
    Ok(command)
}

fn npm(payload: &Path, roots: &Roots, name: &str, version: &str) -> Result<PathBuf> {
    run(manager(roots, "npm", payload)?
        .args(["install", "--prefix"])
        .arg(payload)
        .args([
            "--ignore-scripts",
            "--no-fund",
            "--no-audit",
            "--no-save",
            "--package-lock=false",
            "--",
        ])
        .arg(format!("{name}@{version}")))?;
    let (command, found) = npm_command(payload, name)
        .context("the package does not say which of its programs is the agent")?;
    ensure!(
        found.as_deref() == Some(version),
        "unexpected npm package version"
    );
    Ok(command)
}

fn python(payload: &Path, roots: &Roots, name: &str, version: &str) -> Result<PathBuf> {
    let bin = payload.join("bin");
    run(manager(roots, "uv", payload)?
        .env("UV_TOOL_DIR", payload.join("tools"))
        .env("UV_TOOL_BIN_DIR", &bin)
        .args([
            "--no-config",
            "tool",
            "install",
            "--no-build",
            "--no-python-downloads",
        ])
        .arg(format!("{name}=={version}")))?;
    let preferred = bin.join(name);
    if is_executable(&preferred) {
        return Ok(preferred);
    }
    let commands: Vec<_> = fs::read_dir(bin)?
        .flatten()
        .map(|f| f.path())
        .filter(|p| is_executable(p))
        .collect();
    ensure!(
        commands.len() == 1,
        "could not identify the agent's command"
    );
    Ok(commands[0].clone())
}

/// Runs `command`, and says what it last said where it fails.
fn run(command: &mut Command) -> Result<()> {
    let name = command.get_program().to_string_lossy().into_owned();
    let ran = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("starting {name}"))?;
    if ran.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&ran.stderr);
    let mut last: Vec<_> = said
        .lines()
        .rev()
        .map(printable)
        .filter(|line| !line.trim().is_empty())
        .take(LAST_LINES)
        .collect();
    last.push(format!("{name} failed ({})", ran.status));
    last.reverse();
    bail!("{}", last.join("\n  "))
}

/// How much of what a failed program said is told.
const LAST_LINES: usize = 12;

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use serde_json::json;

    use super::*;
    use crate::agents::fixtures::{World, agent};
    use crate::agents::{platform, scan};

    struct Yes;

    impl Confirmation for Yes {
        fn confirm(&mut self, _: &Entry, _: &Plan, _: &Path) -> Result<bool> {
            Ok(true)
        }
    }

    fn install_of(entry: &Entry, roots: &Roots, bytes: &[u8]) -> Result<()> {
        install(entry, roots, Yes, |_| Ok(bytes))
    }

    /// ⚠ An archive can hold a link that leads out of it: what that leads to is
    /// no part of what was checked, and is neither started nor marked to run.
    #[test]
    fn a_program_that_leads_out_of_its_package_is_refused() {
        let world = World::new();
        let theirs = world.0.join("theirs");
        fs::write(&theirs, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&theirs, fs::Permissions::from_mode(0o600)).unwrap();
        let made = world.0.join("made");
        fs::create_dir(&made).unwrap();
        std::os::unix::fs::symlink(&theirs, made.join("agent")).unwrap();
        let tar = Command::new("/usr/bin/tar")
            .args(["-czf", "-", "-C"])
            .arg(&made)
            .arg("agent")
            .output()
            .unwrap();
        let tar: &'static [u8] = tar.stdout.leak();
        let roots = world.roots();
        let hash = digest::digest(&digest::SHA256, tar);
        let hash: String = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        let build =
            json!({"archive": "https://example.org/a.tar.gz", "sha256": hash, "cmd": "./agent"});
        let entry = agent(json!({"binary": {platform(): build}}));
        let why = install_of(&entry, &roots, tar).unwrap_err().to_string();
        assert_eq!(why, "the package's program is not in it");
        assert!(scan(&roots, &[]).is_empty() && !roots.installed.join(&entry.id).exists());
        let mode = fs::metadata(&theirs).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    /// A package manager that fails says why, and so does the install.
    #[test]
    fn why_a_package_was_not_installed_is_said() {
        let world = World::new();
        let roots = world.roots();
        let npm = world.0.join("npm");
        fs::write(
            &npm,
            "#!/bin/sh\necho 'npm error code E404' >&2\nprintf 'not \\033[2Jthere\\n' >&2\nexit 7\n",
        )
        .unwrap();
        fs::set_permissions(npm, fs::Permissions::from_mode(0o700)).unwrap();
        let entry = agent(json!({"npx": {"package": "tool@1.2.3"}}));
        let why = format!("{:#}", install_of(&entry, &roots, b"").unwrap_err());
        assert!(
            why.contains("npm error code E404") && why.contains("not [2Jthere"),
            "{why}"
        );
        assert!(!roots.installed.join(&entry.id).exists());
    }
}
