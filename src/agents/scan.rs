use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use tracing::debug;

use super::known::KNOWN;
use super::{
    Agent, ByHand, MANIFEST, Roots, Source, confined, environment, executable_in, inside,
    is_executable, is_part, json, registry_id, strings,
};
use crate::text;

/// One runnable command per ID, preferring the first valid explicit entry, then PATH,
/// then the registry installation.
pub fn scan(roots: &Roots, by_hand: &[ByHand]) -> Vec<Agent> {
    let mut found: Vec<Agent> = by_hand
        .iter()
        .filter(|agent| agent.validate().is_ok())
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
    found.extend(on_path(&roots.path));
    if let Some(dir) = &roots.installed {
        found.extend(installed_in(dir));
    }
    // Stable sorting keeps the highest-priority command first for each ID.
    found.sort_by(|a, b| a.id.cmp(&b.id));
    found.dedup_by(|a, b| a.id == b.id);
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
pub(super) fn installed_in(dir: &Path) -> Vec<Agent> {
    if !dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        return Vec::new();
    }
    let found: Vec<Agent> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let id = name.to_str().filter(|id| registry_id(id))?;
            installed(&entry.path(), id)
        })
        .collect();
    if found.is_empty() {
        debug!(dir = %dir.display(), "no agents installed");
    }
    found
}

/// A relocated package must still resolve to an executable inside its own version.
pub(super) fn installed(folder: &Path, id: &str) -> Option<Agent> {
    let manifest_path = folder.join(MANIFEST);
    if !folder.symlink_metadata().ok()?.is_dir()
        || !manifest_path.symlink_metadata().ok()?.is_file()
    {
        return None;
    }
    let manifest = json(&manifest_path)?;
    let version = text(&manifest, "version").filter(|v| is_part(v))?;
    let relative = inside(text(&manifest, "command")?)?;
    let kept = folder.join(version);
    if !relative.starts_with(version) || !kept.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let command = folder.join(relative);
    let env = environment(&manifest)?;
    let args = strings(&manifest)?;
    (confined(&kept, &command) && is_executable(&command)).then(|| Agent {
        name: text(&manifest, "name").unwrap_or(id).to_owned(),
        version: Some(version.to_owned()),
        command,
        args,
        env,
        source: Source::Installed,
        id: id.to_owned(),
    })
}
