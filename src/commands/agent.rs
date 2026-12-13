//! `telmoni agent`: the coding agents on this machine, and the ones chosen.

use std::path::Path;

use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use serde_json::{Value, json};

use crate::acp::{Offer, PATIENCE, Said, SignIn, ask_programs};
use crate::agents::install::{Offered, Way, install, registry};
use crate::agents::{Agent, ByHand, Roots, is_executable, scan, sign_in_with};
use crate::client::{SLUG_MAX, is_slug};
use crate::config::{add_agent, add_agent_by_hand, load_config, remove_agent};
use crate::transport::{clipped, printable};

/// Arguments for `telmoni agent`.
#[derive(Debug, Args)]
pub struct AgentArgs {
    #[command(subcommand)]
    pub command: AgentCommand,
}

#[derive(Debug, Subcommand)]
pub enum AgentCommand {
    /// Look for agents on this machine: on PATH and among those `agent install` put here.
    Scan,
    /// List the agents in the ACP registry, and how each installs on this machine.
    Registry,
    /// Install an agent from the ACP registry, and add it.
    Install(Installed),
    /// Show the agents you have added, and what each says it can do.
    List(Listing),
    /// Add an agent a scan found, or with --command one it did not.
    Add(Added),
    /// Remove an agent you added. Nothing on the machine is deleted.
    Remove(Id),
}

#[derive(Debug, Args)]
pub struct Listing {
    /// Format output as machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct Id {
    /// The agent's id, as `telmoni agent list` shows it.
    pub id: String,
}

#[derive(Debug, Args)]
pub struct Installed {
    /// The agent's id, as `telmoni agent registry` lists it.
    pub id: String,
}

#[derive(Debug, Args)]
pub struct Added {
    /// The agent's id, as `telmoni agent scan` shows it; with --command, a
    /// name of your own in lowercase letters, digits and single hyphens.
    pub id: String,
    /// An agent no scan finds: the program that speaks the protocol, by its
    /// absolute path.
    #[arg(long, value_name = "PATH")]
    pub command: Option<std::path::PathBuf>,
    /// With --command, the arguments that start it speaking the protocol.
    #[arg(last = true, value_name = "ARGS", requires = "command")]
    pub args: Vec<String>,
}

/// How a person with no agent added finds and adds one.
pub(crate) const ADD_ONE: &str = "telmoni agent scan shows what is on this machine, and \
     telmoni agent add <ID> adds one; telmoni agent registry lists what the ACP registry offers";

/// Executes `telmoni agent` over what `roots` holds and the configuration
/// file at `path`. `binary` is this program, for the process that watches
/// an agent `list` starts.
pub async fn execute(
    args: AgentArgs,
    roots: &Roots,
    path: &Path,
    binary: Option<&Path>,
) -> Result<()> {
    match args.command {
        AgentCommand::Scan => {
            let config = load_config(path)?;
            let found = scan(roots, &config.agent_commands);
            if found.is_empty() {
                say!(
                    "No agents found on this machine, on PATH or among those telmoni agent install put here. \
                     telmoni agent registry lists what the ACP registry offers."
                );
                return Ok(());
            }
            say!("Agents found on this machine");
            for line in table(found.iter().map(|agent| {
                let state = added_state(&config.agents, &agent.id);
                row(agent, agent.version.as_deref(), state)
            })) {
                say!("{line}");
            }
            say!("Add one with: telmoni agent add <ID>");
        }
        AgentCommand::Registry => {
            let offered = registry(&roots.registry).await?;
            let added = load_config(path)?.agents;
            for line in listed_in_registry(&offered, &added) {
                say!("{line}");
            }
        }
        AgentCommand::Install(Installed { id }) => {
            let offered = registry(&roots.registry).await?;
            for line in install_listed(&offered, &id, roots, path).await? {
                say!("{line}");
            }
        }
        AgentCommand::List(Listing { json }) => {
            let config = load_config(path)?;
            if config.agents.is_empty() && !json {
                say!("No agents added. {ADD_ONE}.");
                return Ok(());
            }
            let found = scan(roots, &config.agent_commands);
            // ⚠ Asked in the configuration directory, never the working one:
            // a checkout this is run in must not have agents started in it.
            let listed = asked(
                &config.agents,
                &found,
                path.parent().unwrap_or(path),
                binary,
            );
            if json {
                let agents: Vec<Value> = listed.iter().map(Listed::json).collect();
                say!("{:#}", json!({ "agents": agents }));
                return Ok(());
            }
            say!("Your agents");
            for (line, listed) in table(listed.iter().map(Listed::row)).zip(&listed) {
                say!("{line}");
                for detail in listed.details() {
                    say!("      {detail}");
                }
            }
        }
        AgentCommand::Add(Added {
            id,
            command: Some(command),
            args,
        }) => {
            if !is_slug(&id) {
                bail!(
                    "an agent's id is lowercase letters and digits in runs joined by single hyphens, at most {SLUG_MAX} characters"
                );
            }
            // Never one resolved against the working directory.
            if !command.is_absolute() {
                bail!("--command takes an absolute path");
            }
            if !is_executable(&command) {
                bail!(
                    "{} is not a program this machine can run",
                    command.display()
                );
            }
            add_agent_by_hand(
                path,
                ByHand {
                    id: id.clone(),
                    command,
                    args,
                },
            )?;
            say!("✓ Added {id}");
        }
        AgentCommand::Add(Added { id, .. }) => {
            let found = scan(roots, &load_config(path)?.agent_commands);
            let Some(agent) = found.iter().find(|agent| agent.id == id) else {
                bail!(
                    "no agent `{}` found on this machine: telmoni agent scan lists what is here, \
                     and --command names one it does not find",
                    printable(&id)
                );
            };
            if add_agent(path, &agent.id)? {
                say!("✓ Added {} ({})", agent.id, printable(&agent.name));
            } else {
                say!("{} is already added", agent.id);
            }
        }
        AgentCommand::Remove(Id { id }) => {
            if !remove_agent(path, &id)? {
                bail!(
                    "`{}` is not one of your agents: telmoni agent list shows them",
                    printable(&id)
                );
            }
            say!("✓ Removed {}", printable(&id));
        }
    }
    Ok(())
}

fn added_state(added: &[String], id: &str) -> &'static str {
    if added.iter().any(|known| known == id) {
        "added"
    } else {
        "-"
    }
}

/// `agent registry`: what the registry offers this machine, and which are added.
fn listed_in_registry(offered: &[Offered], added: &[String]) -> impl Iterator<Item = String> {
    let rows = table(offered.iter().map(|agent| {
        vec![
            agent.id.clone(),
            clipped(&printable(&agent.name)),
            clipped(&printable(&agent.version)),
            added_state(added, &agent.id).to_owned(),
            agent.way.label().to_owned(),
        ]
    }));
    std::iter::once("Agents in the ACP registry".to_owned())
        .chain(rows)
        .chain(std::iter::once(
            "Install one with: telmoni agent install <ID>".to_owned(),
        ))
}

/// Installs `id` from the registry's `offered` and adds it, and says what
/// `agent install <ID>` prints, so a test reads it rather than stdout.
pub async fn install_listed(
    offered: &[Offered],
    id: &str,
    roots: &Roots,
    path: &Path,
) -> Result<Vec<String>> {
    let Some(agent) = offered.iter().find(|agent| agent.id == id) else {
        bail!(
            "no agent `{}` in the ACP registry: telmoni agent registry lists them",
            printable(id)
        );
    };
    let Some(home) = &roots.installed else {
        bail!("no folder to install agents in");
    };
    if matches!(agent.way, Way::Build { .. } | Way::Npm { .. }) {
        eprintln!("Installing {} {} ...", agent.id, printable(&agent.version));
    }
    let (placed, added) = install(agent, home, npm(&roots.path).as_deref(), path).await?;
    let added = if added {
        "and added it"
    } else {
        "already added"
    };
    let mut lines = vec![format!(
        "✓ Installed {} {} ({}), {added}",
        placed.id,
        printable(&agent.version),
        printable(&placed.name)
    )];
    if let Some(command) = sign_in_with(&placed.id) {
        lines.push(format!("If it needs a sign-in, sign in with: {command}"));
    }
    Ok(lines)
}

/// npm, where it is on `PATH`.
fn npm(path: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
    path.iter()
        .find_map(|dir| crate::agents::executable_in(dir, "npm"))
}

/// One of the person's agents as `list` shows it.
/// Each of `ids` with the agent `found` holds for it, if any, and what that
/// agent said when asked in `cwd`, all at once, or why it could not be.
pub(crate) fn asked<'a>(
    ids: &'a [String],
    found: &'a [Agent],
    cwd: &Path,
    binary: Option<&Path>,
) -> Vec<Listed<'a>> {
    let here = |id: &String| found.iter().find(|agent| &agent.id == id);
    let mut said = ask_programs(
        ids.iter().filter_map(here).map(Agent::program),
        cwd,
        binary,
        PATIENCE,
    )
    .into_iter();
    ids.iter()
        .map(|id| {
            let agent = here(id).map(|agent| {
                let said = said.next().map_or_else(
                    || Err("the agent could not be asked".to_owned()),
                    |said| said.map_err(|why| format!("{why:#}")),
                );
                (agent, said)
            });
            Listed { id, agent }
        })
        .collect()
}

pub(crate) struct Listed<'a> {
    pub(crate) id: &'a str,
    /// Where it is, and what it said when asked or why it could not be;
    /// none when it is no longer found on this machine.
    pub(crate) agent: Option<(&'a Agent, Result<Said, String>)>,
}

impl Listed<'_> {
    /// Its version: the agent's own word for it, where it gave one.
    fn version(&self) -> Option<&str> {
        let (agent, said) = self.agent.as_ref()?;
        said.as_ref()
            .ok()
            .and_then(|said| said.version.as_deref())
            .or(agent.version.as_deref())
    }

    /// Its row, with [`Self::version`].
    fn row(&self) -> Vec<String> {
        let Some((agent, said)) = &self.agent else {
            let mut gone = vec![printable(self.id)];
            gone.resize(5, String::new());
            gone.push("no longer found on this machine".to_owned());
            return gone;
        };
        let state = match said.as_ref().map(|said| said.sign_in) {
            Ok(SignIn::SignedIn) => "signed in",
            Ok(SignIn::SignedOut) => "not signed in",
            Ok(SignIn::NotNeeded) => "no sign-in needed",
            Ok(SignIn::Unknown) => "sign-in unknown",
            Err(_) => "not usable",
        };
        row(agent, self.version(), state)
    }

    /// The lines under its row: for one not ready the step that fixes it,
    /// then its models and modes.
    fn details(&self) -> Vec<String> {
        let Some((agent, said)) = &self.agent else {
            return Vec::new();
        };
        let said = match said {
            Ok(said) => said,
            Err(why) => return vec![printable(why)],
        };
        let mut lines = Vec::new();
        if said.sign_in == SignIn::SignedOut {
            lines.push(match sign_in_with(&agent.id) {
                Some(command) => format!("sign in with: {command}"),
                None => "sign in with the agent's own program".to_owned(),
            });
        }
        lines.push(match &said.models {
            Some(models) => format!("models: {}", names(models)),
            None => "models: not said outside a chat".to_owned(),
        });
        if let Some(modes) = &said.modes {
            lines.push(format!("modes: {}", names(modes)));
        }
        lines
    }

    /// It as an object for `--json`. ⚠ What an agent or a file on disk said
    /// passes through `printable`: JSON escapes the controls alone.
    fn json(&self) -> Value {
        let (agent, said) = match &self.agent {
            Some((agent, said)) => (Some(*agent), said.as_ref().ok()),
            None => (None, None),
        };
        let problem = match &self.agent {
            Some((_, Err(why))) => Some(printable(why)),
            _ => None,
        };
        let offered = |offer: Option<&Offer>| {
            offer.map(|offer| {
                offer
                    .choices
                    .iter()
                    .map(|choice| json!({ "id": printable(&choice.id), "name": printable(&choice.name) }))
                    .collect::<Vec<_>>()
            })
        };
        let models = said.and_then(|said| said.models.as_ref());
        let modes = said.and_then(|said| said.modes.as_ref());
        let signed_out = said.is_some_and(|said| said.sign_in == SignIn::SignedOut);
        json!({
            "id": printable(self.id),
            "found": agent.is_some(),
            "name": agent.map(|agent| printable(&agent.name)),
            "version": self.version().map(printable),
            "source": agent.map(|agent| agent.source.label()),
            "command": agent.map(|agent| printable(&agent.command.to_string_lossy())),
            "args": agent.map(|agent| agent.args.iter().map(|arg| printable(arg)).collect::<Vec<_>>()),
            "signIn": said.map(|said| match said.sign_in {
                SignIn::SignedIn => "signedIn",
                SignIn::SignedOut => "signedOut",
                SignIn::NotNeeded => "notNeeded",
                SignIn::Unknown => "unknown",
            }),
            "signInWith": agent
                .filter(|_| signed_out)
                .and_then(|agent| sign_in_with(&agent.id)),
            "problem": problem,
            "model": models.map(|models| printable(&models.current)),
            "models": offered(models),
            "mode": modes.map(|modes| printable(&modes.current)),
            "modes": offered(modes),
        })
    }
}

/// An offer's names on one line, the chosen one marked.
fn names(offer: &Offer) -> String {
    offer
        .choices
        .iter()
        .map(|choice| {
            let mark = if choice.id == offer.current { "*" } else { "" };
            format!("{mark}{}", printable(&choice.name))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// An agent as a row: id, name, version, state, where it was found, and the
/// command that starts it. ⚠ The name, version and arguments come from files
/// on disk, so each passes through `printable`.
fn row(agent: &Agent, version: Option<&str>, state: &str) -> Vec<String> {
    let command = agent.command_line();
    vec![
        agent.id.clone(),
        printable(&agent.name),
        version.map_or_default(printable),
        state.to_owned(),
        agent.source.label().to_owned(),
        command,
    ]
}

/// `rows` as indented lines, each column as wide as its longest cell.
fn table(rows: impl Iterator<Item = Vec<String>>) -> impl Iterator<Item = String> {
    let rows: Vec<_> = rows.collect();
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..columns)
        .map(|column| {
            rows.iter()
                .filter_map(|row| row.get(column))
                .map(|cell| cell.chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    rows.into_iter().map(move |row| {
        let mut line = String::from(" ");
        for (cell, width) in row.iter().zip(&widths) {
            line.push(' ');
            line.push_str(cell);
            line.extend(std::iter::repeat_n(' ', width - cell.chars().count() + 1));
        }
        line.trim_end().to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each registry row shows its printable name, how it installs and whether it is added.
    #[test]
    fn registry_rows_show_the_install_method_and_added_state() {
        let offered = crate::agents::install::offered(&json!({"agents":[
            {"id":"beta","version":"2.0.0","distribution":{"uvx":{}}},
            {"id":"alpha","name":"A\nB","version":"1.0.0","distribution":{"npx":{"package":"alpha"}}}
        ]}));
        let lines: Vec<_> = listed_in_registry(&offered, &["beta".to_owned()]).collect();
        assert_eq!(
            lines,
            [
                "Agents in the ACP registry",
                "  alpha  AB    1.0.0  -      npm",
                "  beta   beta  2.0.0  added  uvx only",
                "Install one with: telmoni agent install <ID>",
            ]
        );
    }
}
