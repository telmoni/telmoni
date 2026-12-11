//! A project's run settings: what `.telmoni/settings.json` in the chat's
//! folder names. ⚠ Whoever can write the repository chose them: a command
//! named there is shown to the person before it runs, and runs only closed
//! off as a run's agent is.

use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// Where the settings are kept, from the chat's folder.
pub(super) const FILE: &str = ".telmoni/settings.json";

/// The most of the file that is read: settings take a few lines.
const MOST: u64 = 64 * 1024;

/// What a project's settings name.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Settings {
    /// The command the project's tests run with, given to the system's
    /// shell in the chat's folder of a checkout.
    pub(super) test: Option<String>,
}

/// The settings of the project in `folder`: none, where it has no file.
pub(super) fn read(folder: &Path) -> Result<Settings> {
    let path = folder.join(FILE);
    // A pipe or a device in its place would be waited on, maybe for ever.
    match std::fs::metadata(&path) {
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
        Err(why) => return Err(why).with_context(|| format!("{FILE} could not be read")),
        Ok(found) if !found.is_file() => bail!("{FILE} is not a file"),
        Ok(_) => {}
    }
    let mut text = Vec::new();
    std::fs::File::open(&path)
        .and_then(|file| file.take(MOST + 1).read_to_end(&mut text))
        .with_context(|| format!("{FILE} could not be read"))?;
    if u64::try_from(text.len()).unwrap_or(u64::MAX) > MOST {
        bail!("{FILE} is larger than {} KiB", MOST / 1024);
    }
    let read: Value =
        serde_json::from_slice(&text).with_context(|| format!("{FILE} is not JSON"))?;
    let Some(read) = read.as_object() else {
        bail!("{FILE} must hold one JSON object");
    };
    let test = match read.get("test") {
        None | Some(Value::Null) => None,
        Some(Value::String(test)) if test.trim().is_empty() => {
            bail!("{FILE} names an empty test command")
        }
        Some(Value::String(test)) => Some(test.clone()),
        Some(_) => bail!("`test` in {FILE} must be a string: the command the tests run with"),
    };
    Ok(Settings { test })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of the test's own, with `text` as its settings where given.
    fn folder(name: &str, text: Option<&str>) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("telmoni-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".telmoni")).unwrap();
        if let Some(text) = text {
            std::fs::write(dir.join(FILE), text).unwrap();
        }
        dir
    }

    /// What the settings `text` are read as, or why they are not.
    fn read_as(name: &str, text: Option<&str>) -> Result<Settings, String> {
        let dir = folder(name, text);
        let read = read(&dir).map_err(|why| format!("{why:#}"));
        std::fs::remove_dir_all(&dir).unwrap();
        read
    }

    #[test]
    fn the_test_command_is_read_and_what_is_wrong_said() {
        assert_eq!(read_as("none", None), Ok(Settings::default()));
        assert_eq!(
            read_as("test", Some(r#"{"test": "make check", "later": 1}"#)),
            Ok(Settings {
                test: Some("make check".to_owned())
            })
        );
        assert_eq!(
            read_as("null", Some(r#"{"test": null}"#)),
            Ok(Settings::default())
        );
        assert_eq!(
            read_as("empty", Some(r#"{"test": "  "}"#)),
            Err(format!("{FILE} names an empty test command"))
        );
        assert_eq!(
            read_as("number", Some(r#"{"test": 1}"#)),
            Err(format!(
                "`test` in {FILE} must be a string: the command the tests run with"
            ))
        );
        assert_eq!(
            read_as("list", Some("[]")),
            Err(format!("{FILE} must hold one JSON object"))
        );
        let broken = read_as("broken", Some("{")).unwrap_err();
        assert!(
            broken.starts_with(&format!("{FILE} is not JSON: ")),
            "{broken}"
        );
        let large = format!(r#"{{"test": "{}"}}"#, "x".repeat(70 * 1024));
        assert_eq!(
            read_as("large", Some(&large)),
            Err(format!("{FILE} is larger than 64 KiB"))
        );
    }

    // A pipe where the file would be is said, and never waited on.
    #[cfg(unix)]
    #[test]
    fn a_pipe_in_place_of_the_settings_is_not_read() {
        let dir = folder("pipe", None);
        let made = std::process::Command::new("/usr/bin/mkfifo")
            .arg(dir.join(FILE))
            .status()
            .unwrap();
        assert!(made.success());
        let read = read(&dir).map_err(|why| format!("{why:#}"));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(read, Err(format!("{FILE} is not a file")));
    }
}
