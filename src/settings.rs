//! The agents the person added: `config.json`, beside the saved sign-ins. It
//! holds no secret.

use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Deserializer, Serialize};

use telmoni::acp::{Offered, Protocol};
use telmoni::agents::{ByHand, Roots};

use crate::server::store;

#[derive(Default, Serialize, Deserialize)]
pub struct Settings {
    /// The ids of the agents added with `agent add`, in the order added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
    /// Agents named with `agent add --command`: how each is started.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_commands: Vec<ByHand>,
    /// The one version of ACP that an agent uses, by its id, for those where
    /// the person set one.
    #[serde(
        default,
        deserialize_with = "protocols",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub agent_protocols: BTreeMap<String, Protocol>,
    /// The provider's read-only ACP mode id for each agent the person trusts to review.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub review_modes: BTreeMap<String, String>,
    /// What an earlier or later version keeps here, left as it is.
    #[serde(flatten)]
    rest: serde_json::Map<String, serde_json::Value>,
}

/// Reads [`Settings::agent_protocols`]. ⚠ A person who writes there may use the
/// word by which the command takes one out.
fn protocols<'de, D: Deserializer<'de>>(held: D) -> Result<BTreeMap<String, Protocol>, D::Error> {
    #[derive(Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Set {
        Auto,
        V1,
        V2,
    }
    let set = BTreeMap::<String, Set>::deserialize(held)?;
    let set = set.into_iter().filter_map(|(id, set)| match set {
        Set::Auto => None,
        Set::V1 => Some((id, Protocol::V1)),
        Set::V2 => Some((id, Protocol::V2)),
    });
    Ok(set.collect())
}

impl Settings {
    /// The versions of ACP offered to the agent `id`: the one the person set
    /// for it, or up to the highest that is offered to all. ⚠ v2 is in
    /// preview: until it is not, it is for the person to ask for.
    pub fn offered(&self, id: &str) -> Offered {
        if let Some(&only) = self.agent_protocols.get(id) {
            return Offered::Only(only);
        }
        let on = env::var_os("TELMONI_ACP_V2").is_some_and(|on| !on.is_empty() && on != "0");
        Offered::UpTo(if on { Protocol::V2 } else { Protocol::V1 })
    }
}

/// Where the settings and chats are kept. ⚠ Never a path resolved against
/// the working directory: the settings name programs to start, so a checkout
/// this is run in could name its own.
pub fn directory() -> Result<PathBuf> {
    let directory = store::directory().map_err(|why| anyhow::anyhow!("{why}"))?;
    if !directory.is_absolute() {
        bail!("agents and chats need an absolute path in TELMONI_CONFIG_DIR");
    }
    Ok(directory)
}

fn file(directory: &Path) -> PathBuf {
    directory.join("config.json")
}

/// The settings in `directory`; a missing file is the default.
pub fn load(directory: &Path) -> Result<Settings> {
    let path = file(directory);
    let held = match fs::read(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Settings::default()),
        held => held.with_context(|| format!("could not read {}", path.display()))?,
    };
    serde_json::from_slice(&held).with_context(|| format!("could not read {}", path.display()))
}

pub fn ensure_directory(directory: &Path) -> Result<()> {
    telmoni::private_dir(directory)
        .with_context(|| format!("could not make {}", directory.display()))
}

/// Changes the file under a lock, whole or not at all, when `change` says it
/// changed anything.
fn update(directory: &Path, change: impl FnOnce(&mut Settings) -> bool) -> Result<bool> {
    ensure_directory(directory)?;
    // A person can keep it elsewhere, with a link in its place: that stays.
    let path = file(directory);
    let path = fs::canonicalize(&path).unwrap_or(path);
    let saving = || format!("could not save {}", path.display());
    let lock = fs::File::create(directory.join("config.lock")).with_context(saving)?;
    lock.lock().with_context(saving)?;
    let mut settings = load(directory)?;
    if !change(&mut settings) {
        return Ok(false);
    }
    let next = path.with_extension("json.new");
    fs::write(&next, serde_json::to_vec_pretty(&settings)?).with_context(saving)?;
    fs::rename(&next, &path).with_context(saving)?;
    Ok(true)
}

/// Adds the agent `id`; false if it was there.
pub fn add(directory: &Path, id: &str) -> Result<bool> {
    update(directory, |settings| {
        let new = !settings.agents.iter().any(|added| added == id);
        if new {
            settings.agents.push(id.to_owned());
        }
        new
    })
}

/// Adds `named`, in place of any with its id that was named before.
pub fn add_by_hand(directory: &Path, named: ByHand) -> Result<()> {
    update(directory, |settings| {
        // An id can now name a different program with different modes.
        settings.review_modes.remove(&named.id);
        settings.agent_commands.retain(|known| known.id != named.id);
        if !settings.agents.contains(&named.id) {
            settings.agents.push(named.id.clone());
        }
        settings.agent_commands.push(named);
        true
    })
    .map(drop)
}

/// Has the agent `id` use the version `only` of ACP, or with none whichever it
/// agrees to; false if it is not one of the person's.
pub fn use_protocol(directory: &Path, id: &str, only: Option<Protocol>) -> Result<bool> {
    let mut added = false;
    update(directory, |settings| {
        added = settings.agents.iter().any(|added| added == id);
        if !added {
            return false;
        }
        let set = &mut settings.agent_protocols;
        let before = match only {
            Some(only) => set.insert(id.to_owned(), only),
            None => set.remove(id),
        };
        before != only
    })?;
    Ok(added)
}

/// Sets or clears the exact ACP mode the person chose for reviews.
pub fn review_mode(directory: &Path, id: &str, mode: Option<String>) -> Result<bool> {
    update(directory, |settings| {
        if !settings.agents.iter().any(|added| added == id) {
            return false;
        }
        if let Some(mode) = mode {
            settings.review_modes.insert(id.to_owned(), mode);
        } else {
            settings.review_modes.remove(id);
        }
        true
    })
}

/// Removes the agent `id`, and what was set for it; false if it was not there.
pub fn remove(directory: &Path, id: &str) -> Result<bool> {
    update(directory, |settings| {
        let held = |of: &Settings| (of.agents.len(), of.agent_commands.len());
        let before = held(settings);
        settings.agents.retain(|added| added != id);
        settings.agent_commands.retain(|named| named.id != id);
        settings.review_modes.remove(id);
        let set = settings.agent_protocols.remove(id);
        held(settings) != before || set.is_some()
    })
}

/// This program, to be run again beside each agent it starts. ⚠ On Linux by
/// the system's own name for the one running, since an update can have put
/// another in its place.
pub fn this_program() -> Option<PathBuf> {
    if cfg!(target_os = "linux") {
        return Some(PathBuf::from("/proc/self/exe"));
    }
    env::current_exe().ok()
}

/// Read the search directories from the environment. `Roots` ignores relative paths.
pub fn roots(directory: &Path) -> Roots {
    let folder = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let data = if cfg!(target_os = "macos") {
        folder("HOME").map(|home| home.join("Library/Application Support"))
    } else if cfg!(windows) {
        folder("LOCALAPPDATA")
    } else {
        folder("XDG_DATA_HOME").or_else(|| folder("HOME").map(|home| home.join(".local/share")))
    };
    Roots {
        path: env::var_os("PATH").map_or_default(|path| env::split_paths(&path).collect()),
        data,
        installed: directory.join("agents"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What names the programs to start is kept where only its owner can
    /// look, and so is every folder made on the way there.
    #[cfg(unix)]
    #[test]
    fn the_folder_is_made_for_its_owner_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = env::temp_dir().join(format!("telmoni-settings-{}", uuid::Uuid::now_v7()));
        let directory = scratch.join("telmoni");
        assert!(add(&directory, "fake").unwrap());
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&scratch), mode(&directory)), (0o700, 0o700));
        assert_eq!(load(&directory).unwrap().agents, ["fake"]);
        fs::remove_dir_all(scratch).unwrap();
    }

    /// A version set by hand may be `auto`, and one that there is not is named.
    #[test]
    fn a_version_set_by_hand_is_read_as_the_command_has_it() {
        let read = |set: &str| {
            let held = format!(r#"{{"agent_protocols":{{"a":"v1","b":"{set}"}}}}"#);
            serde_json::from_str::<Settings>(&held).map(|read| read.agent_protocols)
        };
        let v1 = ("a".to_owned(), Protocol::V1);
        assert_eq!(read("auto").unwrap(), BTreeMap::from([v1.clone()]));
        let v2 = ("b".to_owned(), Protocol::V2);
        assert_eq!(read("v2").unwrap(), BTreeMap::from([v1, v2]));
        assert!(read("v3").unwrap_err().to_string().contains("`v3`"));
    }
}
