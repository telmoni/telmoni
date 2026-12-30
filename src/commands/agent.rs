//! `telmoni agent`: the coding agents on this machine, and the ones chosen.

#[cfg(all(test, unix))]
#[path = "../agents/fixtures.rs"]
mod fixtures;

use std::collections::BTreeMap;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand, ValueEnum};
use serde_json::{Value, json};

use telmoni::acp::{Offer, Offered, PATIENCE, Protocol, Said, SignIn, ask_each, probe_problem};
use telmoni::agents::install::{self, Confirmation};
use telmoni::agents::registry::{self, Entry, Plan, SourcePackage, catalog, download};
use telmoni::agents::{
    Agent, ByHand, Roots, SLUG_MAX, Source, is_executable, is_slug, platform, scan,
};
use telmoni::text::{printable, quoted};

use super::{tell, warn};
use crate::settings::{self, Settings};

#[derive(Debug, Subcommand)]
pub enum AgentCommand {
    /// Find local agents on PATH, in ACP editors and in Telmoni.
    Scan,
    /// List available ACP Registry agents and refresh offline PATH discovery.
    Registry,
    /// Install an agent from the ACP Registry and add it to your chats.
    Install {
        /// The agent ID shown by `telmoni agent registry`.
        id: String,
    },
    /// Show the agents you have added, and what each says it can do.
    List(Listing),
    /// Add an agent a scan found, or with --command one it did not.
    Add(Added),
    /// Set the one version of ACP an agent uses, or let it agree on one.
    Protocol(Spoken),
    /// Choose the ACP mode your provider enforces as read-only for reviews.
    ReviewMode {
        /// The agent id shown by telmoni agent list.
        id: String,
        /// Exact mode id. Verify that the provider blocks writes by commands and child processes too.
        #[arg(required_unless_present = "clear")]
        mode: Option<String>,
        /// Remove the review mode for this agent.
        #[arg(long, conflicts_with = "mode")]
        clear: bool,
    },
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
    /// The agent's id, as `telmoni agent scan` shows it.
    pub id: String,
}

#[derive(Debug, Args)]
pub struct Spoken {
    /// The agent's id, as `telmoni agent list` shows it.
    pub id: String,
    /// The version it uses from now on.
    pub version: Version,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Version {
    /// ACP v1 and no other.
    V1,
    /// ACP v2 and no other, though it is in preview.
    V2,
    /// Whichever the agent and Telmoni agree on.
    Auto,
}

#[derive(Debug, Args)]
pub struct Added {
    /// The agent's id, as `telmoni agent scan` shows it; with --command, a
    /// name of your own in lowercase letters, digits and hyphens.
    pub id: String,
    /// An agent no scan finds: the program that speaks the protocol, by its
    /// absolute path.
    #[arg(long, value_name = "PATH")]
    pub command: Option<std::path::PathBuf>,
    /// With --command, the arguments that start it speaking the protocol.
    #[arg(last = true, value_name = "ARGS", requires = "command")]
    pub args: Vec<String>,
}

/// Executes `telmoni agent`.
pub fn execute(command: AgentCommand) -> Result<()> {
    let path = &settings::directory()?;
    let roots = &settings::roots(path);
    let binary = settings::this_program();
    let binary = binary.as_deref();
    match command {
        AgentCommand::Registry => {
            for line in read_now(roots, download)? {
                tell(format_args!("{line}"))?;
            }
        }
        AgentCommand::Install { id } => {
            let (input, prompt) = (io::stdin().lock(), io::stderr().lock());
            let done = install_from(path, roots, &id, input, prompt, download)?;
            tell(format_args!("{done}"))?;
        }
        AgentCommand::Scan => {
            let config = settings::load(path)?;
            let found = scan(roots, &config.agent_commands);
            if found.is_empty() {
                tell(format_args!(
                    "No agents found on PATH, in ACP editors or in Telmoni. Try telmoni agent registry."
                ))?;
                return Ok(());
            }
            let added = config.agents;
            tell(format_args!("Agents found on this machine"))?;
            for line in table(found.iter().map(|agent| {
                let state = if added.contains(&agent.id) {
                    "added"
                } else {
                    "-"
                };
                row(agent, agent.version.as_deref(), state)
            })) {
                tell(format_args!("{line}"))?;
            }
            tell(format_args!("Add one with: telmoni agent add <ID>"))?;
        }
        AgentCommand::List(Listing { json }) => {
            let config = settings::load(path)?;
            if config.agents.is_empty() && !json {
                tell(format_args!(
                    "No agents added. telmoni agent scan shows what is on this machine, \
                     and telmoni agent add <ID> adds one."
                ))?;
                return Ok(());
            }
            let found = scan(roots, &config.agent_commands);
            // ⚠ Asked in the configuration directory, never the working one:
            // a checkout this is run in must not have agents started in it.
            let enough = AtomicBool::new(false);
            let listed = asked(&config, &config.agents, &found, path, binary, &enough);
            if json {
                let agents: Vec<Value> = listed.iter().map(Listed::json).collect();
                tell(format_args!("{:#}", json!({ "agents": agents })))?;
                return Ok(());
            }
            tell(format_args!("Your agents"))?;
            for (line, listed) in table(listed.iter().map(Listed::row)).iter().zip(&listed) {
                tell(format_args!("{line}"))?;
                for detail in listed.details() {
                    tell(format_args!("      {detail}"))?;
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
                    "an agent's id is lowercase letters, digits and hyphens, not beginning with a hyphen, at most {SLUG_MAX} characters"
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
            settings::add_by_hand(
                path,
                ByHand {
                    id: id.clone(),
                    command,
                    args,
                },
            )?;
            tell(format_args!("✓ Added {id}"))?;
        }
        AgentCommand::Add(Added { id, .. }) => {
            let named = settings::load(path)?.agent_commands;
            let found = scan(roots, &named);
            let Some(agent) = found.iter().find(|agent| agent.id == id) else {
                if let Some(named) = named.iter().find(|named| named.id == id) {
                    let (id, command) = (printable(&id), named.command.to_string_lossy());
                    bail!(
                        "`{id}` is the command you named, {}, which cannot be started: \
                         telmoni agent remove {id} first, to add another by that ID",
                        printable(&command)
                    );
                }
                bail!(
                    "no agent `{}` found on this machine: telmoni agent scan lists what is here, \
                     telmoni agent registry lists available installs, and --command names a local program",
                    printable(&id)
                );
            };
            if settings::add(path, &agent.id)? {
                tell(format_args!(
                    "✓ Added {} ({})",
                    agent.id,
                    printable(&agent.name)
                ))?;
            } else {
                tell(format_args!("{} is already added", agent.id))?;
            }
        }
        AgentCommand::Protocol(Spoken { id, version }) => {
            let only = match version {
                Version::V1 => Some(Protocol::V1),
                Version::V2 => Some(Protocol::V2),
                Version::Auto => None,
            };
            ensure!(settings::use_protocol(path, &id, only)?, not_yours(&id));
            match only {
                Some(only) => tell(format_args!(
                    "✓ {} uses ACP v{} and no other",
                    printable(&id),
                    only as u64
                ))?,
                None => tell(format_args!(
                    "✓ {} uses the version of ACP it and Telmoni agree on",
                    printable(&id)
                ))?,
            }
        }
        AgentCommand::ReviewMode { id, mode, .. } => {
            if let Some(mode) = &mode {
                ensure!(
                    !mode.trim().is_empty() && printable(mode) == *mode,
                    "give a printable ACP mode id"
                );
            }
            ensure!(
                settings::review_mode(path, &id, mode.clone())?,
                not_yours(&id)
            );
            let id = printable(&id);
            match mode {
                Some(mode) => tell(format_args!(
                    "{id} reviews in ACP mode {mode}. Its provider must enforce read-only access."
                ))?,
                None => tell(format_args!("Cleared the review mode for {id}"))?,
            }
        }
        AgentCommand::Remove(Id { id }) => {
            ensure!(settings::remove(path, &id)?, not_yours(&id));
            tell(format_args!("✓ Removed {}", printable(&id)))?;
        }
    }
    Ok(())
}

fn not_yours(id: &str) -> String {
    let id = printable(id);
    format!("`{id}` is not one of your agents: telmoni agent list shows them")
}

fn refresh(roots: &Roots, entries: &[Entry]) {
    if let Err(why) = registry::cache_commands(roots, entries) {
        warn(format_args!("could not refresh PATH discovery: {why}"));
    }
}

/// The lines of `agent registry`, a scan knowing from then on what the registry has.
fn read_now<R: Read>(roots: &Roots, fetch: impl Fn(&str) -> Result<R>) -> Result<Vec<String>> {
    let agents = catalog(fetch)?;
    refresh(roots, &agents);
    Ok(listing(&agents))
}

/// The registry as `agent registry` shows it: what can be installed here, and what
/// cannot with why, so that nobody looks for an agent that is there.
fn listing(agents: &[Entry]) -> Vec<String> {
    let row = |entry: &Entry, last: String| {
        vec![
            printable(&entry.id),
            printable(&entry.name),
            printable(&entry.version),
            last,
        ]
    };
    let (mut here, mut not) = (Vec::new(), Vec::new());
    for entry in agents {
        match entry.plan() {
            Ok(plan) => {
                let method = match plan.source {
                    SourcePackage::Binary { .. } => "binary",
                    SourcePackage::Npm(_) => "npm",
                    SourcePackage::Python(_) => "uv",
                };
                here.push(row(entry, method.to_owned()));
            }
            Err(why) => not.push(row(entry, printable(&why.to_string()))),
        }
    }
    let mut lines = vec![format!("ACP Registry for {}", platform())];
    lines.extend(table(here.into_iter()));
    if !not.is_empty() {
        lines.push("Not installed by Telmoni on this computer".to_owned());
        lines.extend(table(not.into_iter()));
        lines.push(
            "Install one of these yourself, then add it: telmoni agent add <ID>, or where a scan \
             does not find it, telmoni agent add <ID> --command <PATH> -- <ARGS>"
                .to_owned(),
        );
    }
    lines.push("Install one with: telmoni agent install <ID>".to_owned());
    lines
}

/// Installs and adds the agent `id`, all that is online given by `fetch`, and
/// says what was done.
fn install_from<R: Read>(
    directory: &Path,
    roots: &Roots,
    id: &str,
    input: impl BufRead,
    prompt: impl Write,
    fetch: impl Fn(&str) -> Result<R>,
) -> Result<String> {
    ensure!(is_slug(id), "invalid agent ID");
    let config = settings::load(directory)?;
    ensure!(
        !config.agent_commands.iter().any(|a| a.id == id),
        "{id} has a custom command. Remove it with telmoni agent remove {id} first"
    );
    if let Some(agent) = roots.installed_agent(id) {
        settings::add(directory, id)?;
        return Ok(format!(
            "{id} {} is already installed and added; to install it again, delete {} first",
            printable(&agent.version.unwrap_or_default()),
            roots.installed.join(id).display()
        ));
    }
    let agents = catalog(&fetch)?;
    let entry = agents
        .iter()
        .find(|entry| entry.id == id)
        .with_context(|| {
            format!("no agent `{id}` in the ACP Registry. See telmoni agent registry")
        })?;
    install::install(
        entry,
        roots,
        Prompt {
            input,
            output: prompt,
        },
        fetch,
    )?;
    settings::add(directory, id)?;
    refresh(roots, &agents);
    Ok(format!("✓ Installed and added {id} {}", entry.version))
}

struct Prompt<R, W> {
    input: R,
    output: W,
}

impl<R: BufRead, W: Write> Confirmation for Prompt<R, W> {
    fn confirm(&mut self, entry: &Entry, plan: &Plan, home: &Path) -> Result<bool> {
        let (id, version) = (&entry.id, &entry.version);
        let prompt = &mut self.output;
        writeln!(
            prompt,
            "ACP Registry · {} ({id}) {version}",
            printable(&entry.name)
        )?;
        writeln!(
            prompt,
            "License: {} {}",
            printable(entry.license.as_deref().unwrap_or("unspecified")),
            printable(entry.license_url.as_deref().unwrap_or_default())
        )?;
        match &plan.source {
            SourcePackage::Binary {
                url,
                sha256,
                command,
            } => {
                writeln!(
                    prompt,
                    "Download: {url}\nSHA-256: {sha256}\nProgram: {command:?}"
                )?;
            }
            SourcePackage::Npm(name) => {
                writeln!(prompt, "npm: {name}@{version} (install scripts disabled)")?
            }
            SourcePackage::Python(name) => writeln!(prompt, "PyPI: {name}=={version} (uv)")?,
        }
        writeln!(
            prompt,
            "Arguments: {:?}\nEnvironment: {:?}",
            plan.launch.args, plan.launch.env
        )?;
        write!(
            prompt,
            "Install in {home:?} and use this copy for {id}? Type yes to install: "
        )?;
        prompt.flush()?;
        let mut answer = String::new();
        self.input.read_line(&mut answer)?;
        Ok(answer.trim() == "yes")
    }

    fn starting(&mut self, source: &SourcePackage) -> Result<()> {
        let status = match source {
            SourcePackage::Binary { .. } => "Downloading…",
            SourcePackage::Npm(_) => "Installing with npm…",
            SourcePackage::Python(_) => "Installing with uv…",
        };
        writeln!(self.output, "{status}")?;
        Ok(())
    }
}

/// Each of `ids` with the agent `found` holds for it, if any, and what that
/// agent said when asked in `cwd` as `config` has it, all at once, or why it
/// could not be: none is waited for once there is `enough`.
pub(crate) fn asked<'a>(
    config: &Settings,
    ids: &'a [String],
    found: &'a [Agent],
    cwd: &Path,
    binary: Option<&Path>,
    enough: &AtomicBool,
) -> Vec<Listed<'a>> {
    let here = |id: &String| found.iter().find(|agent| &agent.id == id);
    let agents = ids.iter().filter_map(here);
    let agents = agents.map(|agent| (agent.command(), config.offered(&agent.id)));
    let mut said = ask_each(agents, cwd, binary, PATIENCE, enough).into_iter();
    ids.iter()
        .map(|id| {
            let agent = here(id).map(|agent| {
                let said = said
                    .next()
                    .unwrap_or_else(|| Err(anyhow::anyhow!("the agent could not be asked")));
                (agent, said)
            });
            let offered = config.offered(id);
            Listed { id, offered, agent }
        })
        .collect()
}

/// One of the person's agents as `list` shows it.
pub(crate) struct Listed<'a> {
    pub(crate) id: &'a str,
    offered: Offered,
    /// Where it is, and what it said when asked or why it could not be;
    /// none when it is no longer found on this machine.
    pub(crate) agent: Option<(&'a Agent, Result<Said>)>,
}

impl Listed<'_> {
    /// Prefer the version the running agent reports to the one on disk.
    fn version(&self) -> Option<&str> {
        let (agent, said) = self.agent.as_ref()?;
        said.as_ref()
            .ok()
            .and_then(|said| said.version.as_deref())
            .or(agent.version.as_deref())
    }

    fn row(&self) -> Vec<String> {
        let Some((agent, said)) = &self.agent else {
            let mut gone = vec![printable(self.id)];
            gone.resize(5, String::new());
            gone.push("no longer found on this machine".to_owned());
            return gone;
        };
        let state = match said {
            Ok(said) if said.capabilities.sessions => match said.sign_in {
                SignIn::SignedIn => "signed in",
                SignIn::SignedOut => "not signed in",
                SignIn::NotNeeded => "no sign-in needed",
                SignIn::Unknown => "sign-in unknown",
            },
            _ => "not usable",
        };
        row(agent, self.version(), state)
    }

    /// The one version of ACP that the person set for it.
    fn only(&self) -> Option<Protocol> {
        match self.offered {
            Offered::Only(only) => Some(only),
            Offered::UpTo(_) => None,
        }
    }

    /// The lines under its row: for one not ready the step that fixes it,
    /// then its models and modes.
    fn details(&self) -> Vec<String> {
        let Some((_, said)) = &self.agent else {
            return Vec::new();
        };
        let said = match said {
            Ok(said) if !said.capabilities.sessions => {
                return vec![telmoni::acp::NO_SESSIONS.to_owned()];
            }
            Ok(said) => said,
            Err(why) => return vec![printable(&format!("{why:#}"))],
        };
        let mut lines = vec![support(said, self.only())];
        if let Some(why) = said.sign_in_problem() {
            lines.push(format!("sign-in: {why}"));
        }
        let how = "sign in with the agent's own program";
        match (said.sign_in, &said.sign_in_with) {
            (SignIn::SignedOut, Some(hint)) => lines.push(format!("{how}; it says: {hint}")),
            (SignIn::SignedOut, None) => lines.push(how.to_owned()),
            // Most do not say: whoever is signed in needs none of it.
            (SignIn::Unknown, Some(hint)) => {
                lines.push(format!("if you are signed out, {how}; it says: {hint}"));
            }
            _ => {}
        }
        if let Some(why) = said.options_problem("settings folder") {
            lines.push(format!("models and modes: {why}"));
            if said.sign_in != SignIn::SignedOut {
                lines.push("Try /model and /mode in a chat.".to_owned());
            }
        } else {
            for (title, offer, problem) in [
                (
                    "models",
                    &said.models,
                    said.models_problem("settings folder"),
                ),
                ("modes", &said.modes, said.modes_problem("settings folder")),
            ] {
                if let Some(choices) = offer {
                    lines.push(format!("{title}: {}", names(choices)));
                } else if let Some(why) = problem {
                    lines.push(format!("{title}: {why}"));
                }
            }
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
            Some((_, Ok(said))) if !said.capabilities.sessions => {
                Some(telmoni::acp::NO_SESSIONS.to_owned())
            }
            Some((_, Err(why))) => Some(probe_problem(why)),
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
        json!({
            "id": printable(self.id),
            "found": agent.is_some(),
            "name": agent.map(|agent| printable(&agent.name)),
            "protocolVersion": said.map(|said| said.protocol as u64),
            "onlyProtocolVersion": self.only().map(|only| only as u64),
            "capabilities": said.map(|said| said.capabilities),
            "version": self.version().map(printable),
            "source": agent.map(|agent| source_label(agent.source)),
            "command": agent.map(|agent| printable(&agent.command.to_string_lossy())),
            "args": agent.map(|agent| agent.args.iter().map(|arg| printable(arg)).collect::<Vec<_>>()),
            "env": agent.map(|agent| {
                let set = agent.env.iter();
                set.map(|(name, value)| (printable(name), printable(value)))
                    .collect::<BTreeMap<_, _>>()
            }),
            "signIn": said.map(|said| match said.sign_in {
                SignIn::SignedIn => "signedIn",
                SignIn::SignedOut => "signedOut",
                SignIn::NotNeeded => "notNeeded",
                SignIn::Unknown => "unknown",
            }),
            "signInWith": said.and_then(|said| said.sign_in_with.as_deref()),
            "signInProblem": said.and_then(Said::sign_in_problem),
            "problem": problem,
            "model": models.map(|models| printable(&models.current)),
            "models": offered(models),
            "modelsProblem": said.and_then(|said| said.models_problem("settings folder")),
            "mode": modes.map(|modes| printable(&modes.current)),
            "modes": offered(modes),
            "modesProblem": said.and_then(|said| said.modes_problem("settings folder")),
        })
    }
}

/// The agent's ACP features, independent of what this terminal can send, and
/// whether the version is the `only` one it may use.
fn support(said: &Said, only: Option<Protocol>) -> String {
    let can = said.capabilities;
    let supported = |features: &[(bool, &str)]| {
        features
            .iter()
            .filter_map(|&(yes, name)| yes.then_some(name))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let inputs = supported(&[
        (true, "text"),
        (can.image, "images"),
        (can.audio, "audio"),
        (can.embedded_context, "embedded context"),
    ]);
    let sessions = supported(&[
        (can.sessions, "new"),
        (can.list_sessions, "list"),
        (can.load_session, "load"),
        (can.resume_session, "resume"),
        (can.close_session, "close"),
        (can.delete_session, "delete"),
        (can.session_title, "title"),
    ]);
    let set = if only.is_some() { ", set by you" } else { "" };
    format!(
        "ACP v{}{set} · agent inputs: {inputs} · sessions: {sessions}",
        said.protocol as u64
    )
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

fn source_label(source: Source) -> &'static str {
    match source {
        Source::Path => "PATH",
        Source::Editor => "ACP editor",
        Source::Registry => "ACP Registry",
        Source::ByHand => "you",
    }
}

/// The same shell command appears in a scan and when a chat stops.
pub(super) fn command_line(agent: &Agent) -> String {
    let set = agent
        .env
        .iter()
        .map(|(name, value)| format!("{name}={}", quoted(value)));
    let program = quoted(&agent.command.to_string_lossy());
    let args = agent.args.iter().map(|arg| quoted(arg));
    let line: Vec<String> = set.chain([program]).chain(args).collect();
    printable(&line.join(" "))
}

/// An agent as a row: id, name, version, state, where it was found, and the
/// command that starts it. ⚠ The name, version and arguments come from files
/// on disk, so each passes through `printable`.
fn row(agent: &Agent, version: Option<&str>, state: &str) -> Vec<String> {
    vec![
        agent.id.clone(),
        printable(&agent.name),
        version.map_or_default(printable),
        state.to_owned(),
        source_label(agent.source).to_owned(),
        command_line(agent),
    ]
}

/// `rows` as indented lines, each column as wide as its longest cell.
fn table(rows: impl Iterator<Item = Vec<String>>) -> Vec<String> {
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
    rows.iter()
        .map(|row| {
            let mut line = String::from(" ");
            for (cell, width) in row.iter().zip(&widths) {
                line.push(' ');
                line.push_str(cell);
                line.extend(std::iter::repeat_n(' ', width - cell.chars().count() + 1));
            }
            line.trim_end().to_owned()
        })
        .collect()
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use telmoni::agents::registry::INDEX;

    use super::fixtures::{World, agent, release, sha256};
    use super::*;

    #[test]
    fn optional_check_problems_leave_a_usable_row_and_explain_each_gap() {
        use telmoni::acp::{Capabilities, CheckError};
        let agent = Agent {
            id: "fake".to_owned(),
            name: "Fake".to_owned(),
            version: None,
            command: "/fake".into(),
            args: vec![],
            env: BTreeMap::new(),
            source: Source::ByHand,
        };
        let timeout = CheckError::TimedOut(PATIENCE.answers);
        let unknown = "the agent could not determine its sign-in status with auth/status";
        for (sign_in_error, options_error, status, choices) in [
            (
                Some(timeout),
                CheckError::NotSent,
                "the agent did not answer auth/status in 30 seconds",
                "time ran out before Telmoni could send session/options",
            ),
            (
                None,
                timeout,
                unknown,
                "the agent did not answer session/options in 30 seconds",
            ),
            (
                None,
                CheckError::InvalidDirectory,
                unknown,
                "the settings folder name cannot be sent to session/options as UTF-8",
            ),
        ] {
            let said = Said {
                protocol: Protocol::V1,
                capabilities: Capabilities {
                    sessions: true,
                    auth_status: true,
                    session_options: true,
                    mcp_stdio: true,
                    ..Capabilities::default()
                },
                version: Some("1.2".to_owned()),
                sign_in: SignIn::Unknown,
                sign_in_error,
                options_error: Some(options_error),
                sign_in_with: None,
                models: None,
                modes: None,
            };
            let listed = Listed {
                id: &agent.id,
                offered: Offered::UpTo(Protocol::V1),
                agent: Some((&agent, Ok(said))),
            };
            let row = listed.row();
            assert_eq!(&row[2..4], ["1.2", "sign-in unknown"]);
            let lines = listed.details();
            assert!(lines.contains(&format!("sign-in: {status}")), "{lines:?}");
            assert!(
                lines.contains(&format!("models and modes: {choices}")),
                "{lines:?}"
            );
            let json = listed.json();
            assert_eq!(json["version"], "1.2");
            assert_eq!(json["capabilities"]["sessions"], true);
            assert!(json["problem"].is_null());
            assert_eq!(json["signInProblem"], status);
            assert_eq!(json["modelsProblem"], choices);
            assert_eq!(json["modesProblem"], choices);
        }
    }

    fn install_entry<R: Read>(
        entry: &Entry,
        roots: &Roots,
        input: impl BufRead,
        output: impl Write,
        fetch: impl FnOnce(&str) -> Result<R>,
    ) -> Result<()> {
        install::install(entry, roots, Prompt { input, output }, fetch)
    }

    /// The program of the agents installed here.
    const PROGRAM: &[u8] = b"#!/bin/sh\nexit 0\n";

    /// All that is online: the registry, which has each of `agents` by its ID
    /// and release, and for the build of any of them, [`PROGRAM`].
    fn online(agents: &[(&str, &str)]) -> impl Fn(&str) -> Result<io::Cursor<Vec<u8>>> + use<> {
        let agents: Vec<_> = agents
            .iter()
            .map(|(id, version)| {
                let build = json!({
                    "archive": format!("https://example.org/{id}-{version}"),
                    "sha256": sha256(PROGRAM), "cmd": "./newcomer", "args": ["--stdio"]
                });
                json!({"id": id, "name": id, "version": version,
                    "distribution": {"binary": {platform(): build}}})
            })
            .collect();
        let index = json!({ "agents": agents }).to_string().into_bytes();
        move |url| {
            let there = if url == INDEX {
                index.clone()
            } else {
                PROGRAM.to_vec()
            };
            Ok(io::Cursor::new(there))
        }
    }

    /// ⚠ Each new install reads the registry as it is then: a list kept from
    /// before could be a release behind, or lack what is asked for. No agent is
    /// known here by its ID, so one the registry gets tomorrow installs too.
    #[test]
    fn an_install_takes_what_the_registry_has_now_and_adds_the_agent() {
        let world = World::new();
        let roots = world.roots();
        let install = |has: &[(&str, &str)]| {
            let yes = "yes\n".as_bytes();
            install_from(&world.0, &roots, "newcomer", yes, io::sink(), online(has))
        };
        let why = install(&[("other", "1.0.0")]).unwrap_err().to_string();
        assert!(why.contains("no agent `newcomer` in the ACP Registry"));
        for version in ["1.2.3", "1.3.0"] {
            let done = install(&[("other", "1.0.0"), ("newcomer", version)]).unwrap();
            let said = format!("✓ Installed and added newcomer {version}");
            assert_eq!(done, said);
            assert_eq!(settings::load(&world.0).unwrap().agents, ["newcomer"]);
            let found = scan(&roots, &[]);
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].version.as_deref(), Some(version));
            assert_eq!(found[0].args, ["--stdio"]);
            assert_eq!(fs::read(&found[0].command).unwrap(), PROGRAM);

            // Once it is here, it takes no network and asks nothing.
            let away = |_: &str| -> Result<&[u8]> { panic!("read online") };
            let (none, mut asked) = (io::empty(), Vec::new());
            let again = install_from(&world.0, &roots, "newcomer", none, &mut asked, away).unwrap();
            let home = roots.installed.join("newcomer");
            let said = format!(
                "newcomer {version} is already installed and added; to install it again, delete {} first",
                home.display()
            );
            assert_eq!(again, said);
            assert!(asked.is_empty());
            fs::remove_dir_all(roots.installed.join("newcomer")).unwrap();
        }
        // A scan knows it on PATH from then on.
        fs::write(world.0.join("newcomer"), PROGRAM).unwrap();
        fs::set_permissions(world.0.join("newcomer"), fs::Permissions::from_mode(0o700)).unwrap();
        let found = scan(&roots, &[]);
        assert_eq!((found.len(), found[0].source), (1, Source::Path));
    }

    /// ⚠ An install that comes to nothing, wherever it stops, leaves what there
    /// was: the agents added, the copies of others and what a scan knows. The
    /// next one is asked about anew, and can go well.
    #[test]
    fn an_install_that_fails_or_is_declined_changes_nothing() {
        let world = World::new();
        let roots = world.roots();
        let has = [("first", "1.0.0"), ("newcomer", "1.2.3")];
        let install = |id: &str, answer: &str, fetch: &dyn Fn(&str) -> Result<Box<dyn Read>>| {
            install_from(&world.0, &roots, id, answer.as_bytes(), io::sink(), fetch)
        };
        let there = |url: &str| -> Result<Box<dyn Read>> { Ok(Box::new(online(&has)(url)?)) };
        install("first", "yes\n", &there).unwrap();
        let kept = || {
            let config = fs::read(world.0.join("config.json")).unwrap();
            let known = fs::read(roots.path_cache()).unwrap();
            (config, known, scan(&roots, &[]))
        };
        let before = kept();

        let away = |_: &str| -> Result<Box<dyn Read>> { bail!("no network") };
        let no_registry = |_: &str| -> Result<Box<dyn Read>> { Ok(Box::new(&b"<html>"[..])) };
        let build = |of: fn() -> Result<Box<dyn Read>>| {
            move |url: &str| if url == INDEX { there(url) } else { of() }
        };
        let gone = build(|| bail!("no such build"));
        let other = build(|| Ok(Box::new(&b"#!/bin/sh\nexit 1\n"[..])));
        let cut_short = build(|| {
            struct Lost;
            impl Read for Lost {
                fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                    Err(io::ErrorKind::ConnectionReset.into())
                }
            }
            Ok(Box::new((&PROGRAM[..4]).chain(Lost)))
        });
        for (what, answer, fetch) in [
            ("declined", "no\n", &there as &dyn Fn(&str) -> _),
            ("not answered", "", &there),
            ("no network", "yes\n", &away),
            ("no registry", "yes\n", &no_registry),
            ("no build", "yes\n", &gone),
            ("another build", "yes\n", &other),
            ("a build cut short", "yes\n", &cut_short),
        ] {
            let why = install("newcomer", answer, fetch).unwrap_err().to_string();
            let declined = why == "not confirmed: nothing was installed";
            assert_eq!(declined, answer != "yes\n", "{what}: {why}");
            assert_eq!(kept(), before, "{what}");
            assert!(!roots.installed.join("newcomer").exists(), "{what}");
        }
        install("newcomer", "yes\n", &there).unwrap();
        let added = settings::load(&world.0).unwrap().agents;
        assert_eq!(added, ["first", "newcomer"]);
    }

    #[test]
    fn consent_precedes_the_download_and_only_verified_files_are_discovered() {
        let world = World::new();
        let roots = world.roots();
        let entry = release();
        let home = format!("{:?}", roots.installed.join(&entry.id));
        for answer in ["", "no\n", "maybe\nyes\n"] {
            let mut prompt = Vec::new();
            let away = |_: &str| -> Result<&[u8]> { panic!("unexpected download") };
            let done = install_entry(&entry, &roots, answer.as_bytes(), &mut prompt, away);
            let why = done.unwrap_err().to_string();
            assert_eq!(why, "not confirmed: nothing was installed");
            assert!(!roots.installed.exists());
            let shown = String::from_utf8(prompt).unwrap();
            for text in [
                "Example (example-acp) 1.2.3",
                &home,
                "MIT",
                "https://example.org/download",
                "bin/example",
                "EXAMPLE_MODE",
                "two words",
            ] {
                assert!(shown.contains(text), "{shown}");
            }
        }
        let install = |bytes: &'static [u8]| {
            install_entry(&entry, &roots, "yes\n".as_bytes(), io::sink(), |url| {
                assert_eq!(url, "https://example.org/download");
                Ok(bytes)
            })
        };
        let why = install(b"different").unwrap_err();
        assert!(why.to_string().contains("SHA-256 mismatch"));
        assert!(!roots.installed.join(&entry.id).exists());
        assert!(scan(&roots, &[]).is_empty());

        let script = b"#!/bin/sh\nexit 0\n";
        install(script).unwrap();
        let found = scan(&roots, &[]);
        assert_eq!(found.len(), 1);
        let installed = &found[0];
        assert_eq!(installed.id, entry.id);
        assert_eq!(installed.source, Source::Registry);
        assert_eq!(installed.version.as_deref(), Some("1.2.3"));
        assert_eq!(installed.args, ["serve", "two words"]);
        assert_eq!(installed.env["EXAMPLE_MODE"], "stdio");
        assert_eq!(fs::read(&installed.command).unwrap(), script);
        assert!(install(b"different").is_err());
        assert_eq!(scan(&roots, &[]), found);
    }

    #[test]
    fn npm_installs_a_specific_version_and_uses_the_declared_executable() {
        let world = World::new();
        let roots = world.roots();
        let npm = world.0.join("npm");
        fs::write(
            &npm,
            r#"#!/bin/sh
set -eu
[ "$1" = install ] && [ "$2" = --prefix ] && [ "$3" = "$PWD" ] || exit 8
case " $* " in *" --ignore-scripts "*" -- @company/package@1.2.3 ") ;; *) exit 9 ;; esac
/bin/mkdir -p node_modules/.bin node_modules/@company/package
echo '{"version":"1.2.3","bin":{"runner":"agent.js"}}' > node_modules/@company/package/package.json
echo '#!/bin/sh' > node_modules/.bin/runner
/bin/chmod 755 node_modules/.bin/runner
"#,
        )
        .unwrap();
        fs::set_permissions(npm, fs::Permissions::from_mode(0o700)).unwrap();
        let entry = agent(json!({
            "binary": {"other-os": {"cmd": "./other"}},
            "npx": {"package": "@company/package@1.2.3", "args": ["--stdio"]}
        }));
        let mut shown = Vec::new();
        let away = |_: &str| -> Result<&[u8]> { panic!("binary download") };
        install_entry(&entry, &roots, "yes\n".as_bytes(), &mut shown, away).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.contains("npm: @company/package@1.2.3 "), "{shown}");
        let found = scan(&roots, &[]);
        assert_eq!(found.len(), 1);
        assert!(found[0].command.ends_with("node_modules/.bin/runner"));
        assert_eq!(found[0].args, ["--stdio"]);

        // What npm put there is another release than was asked for and shown.
        fs::remove_dir_all(&roots.installed).unwrap();
        let npm = world.0.join("npm");
        let other = fs::read_to_string(&npm).unwrap();
        fs::write(
            &npm,
            other.replace(r#""version":"1.2.3""#, r#""version":"1.2.4""#),
        )
        .unwrap();
        let why = install_entry(&entry, &roots, "yes\n".as_bytes(), io::sink(), away)
            .unwrap_err()
            .to_string();
        assert_eq!(why, "unexpected npm package version");
        assert!(scan(&roots, &[]).is_empty());
    }

    /// uv installs in the agent's own folder, and from wheels only: ⚠ to build a
    /// package is to run its code. Its program is the one named as the package
    /// is, or the only one there.
    #[test]
    fn uv_installs_a_specific_version_from_wheels_and_uses_its_program() {
        let world = World::new();
        let roots = world.roots();
        let entry = agent(json!({"uvx": {"package": "tool==1.2.3", "args": ["-x"]}}));
        for (programs, runs) in [
            ("runner", Some("runner")),
            ("a-helper tool", Some("tool")),
            ("a-helper runner", None),
        ] {
            let script = r#"#!/bin/sh
set -eu
case " $* " in " --no-config tool install "*" tool==1.2.3 ") ;; *) exit 9 ;; esac
case " $* " in *" --no-build "*) ;; *) exit 8 ;; esac
/bin/mkdir -p "$UV_TOOL_DIR" "$UV_TOOL_BIN_DIR"
for name in PROGRAMS; do
  echo '#!/bin/sh' >"$UV_TOOL_BIN_DIR/$name"
  /bin/chmod 755 "$UV_TOOL_BIN_DIR/$name"
done
"#;
            let uv = world.0.join("uv");
            fs::write(&uv, script.replace("PROGRAMS", programs)).unwrap();
            fs::set_permissions(uv, fs::Permissions::from_mode(0o700)).unwrap();
            let mut shown = Vec::new();
            let done = install_entry(&entry, &roots, "yes\n".as_bytes(), &mut shown, |_| {
                Ok(io::empty())
            });
            let done = done.map_err(|why| why.to_string());
            let shown = String::from_utf8(shown).unwrap();
            assert!(shown.contains("PyPI: tool==1.2.3 "), "{shown}");
            let found = scan(&roots, &[]);
            let home = roots.installed.join(&entry.id);
            if let Some(runs) = runs {
                assert_eq!(done, Ok(()), "{programs}");
                assert_eq!(found.len(), 1);
                assert_eq!(found[0].command, home.join("package/bin").join(runs));
                assert_eq!(found[0].args, ["-x"]);
                fs::remove_dir_all(&roots.installed).unwrap();
            } else {
                let why = "could not identify the agent's command".to_owned();
                assert_eq!(done, Err(why), "{programs}");
                assert!(found.is_empty() && !home.exists());
            }
        }
    }

    #[test]
    fn a_missing_package_manager_stops_the_install_before_the_question() {
        let world = World::new();
        let entry = agent(json!({"npx": {"package": "tool@1.2.3"}}));
        let mut prompt = Vec::new();
        let why = install_entry(
            &entry,
            &world.roots(),
            "yes\n".as_bytes(),
            &mut prompt,
            |_| -> Result<&[u8]> { panic!("unexpected download") },
        );
        assert!(why.unwrap_err().to_string().contains("install npm"));
        assert!(prompt.is_empty());
    }

    #[test]
    fn refreshing_the_registry_teaches_an_offline_scan_new_commands() {
        let world = World::new();
        let roots = world.roots();
        let build = json!({
            "cmd": "./tools/runner", "args":["serve", "two words"], "env":{"EXAMPLE_MODE":"stdio"}
        });
        let catalog = json!({"agents":[
            {"id": "broken"},
            {"id": "future", "name":"Future", "version":"1.2.3",
                "distribution":{"binary":{platform():build.clone(), "other":{"cmd":"./different"}}}},
            {"id":"legacy", "name":"Legacy", "version":"1.2.3",
                "distribution":{"binary":{platform():build}}},
            {"id":"second", "name":"Second", "version":"1.0.0",
                "distribution":{"npx":{"package":"@vendor/another@1.0.0","args":["--acp"]}}},
            {"id":"third", "name":"Third", "version":"3.0.0",
                "distribution":{"uvx":{"package":"example-tool==3.0.0","args":["-x"]}}},
            {"id":"unsafe-path", "name":"Invalid", "version":"2.0.0",
                "distribution":{"binary":{platform():{"cmd":"../different"}}}},
        ]});
        for program in ["runner", "another", "example-tool", "different"] {
            let path = world.0.join(program);
            fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert!(scan(&roots, &[]).is_empty());
        let catalog = catalog.to_string();
        let listed = read_now(&roots, |url| {
            assert_eq!(url, INDEX);
            Ok(catalog.as_bytes())
        });
        assert!(listed.unwrap().iter().any(|line| line.contains("Future")));
        let found = scan(&world.roots(), &[]);
        assert_eq!(
            found.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            ["future", "second", "third"]
        );
        assert_eq!(found[0].command, world.0.join("runner"));
        assert_eq!(found[0].args, ["serve", "two words"]);
        assert_eq!(found[0].env["EXAMPLE_MODE"], "stdio");
        assert_eq!(found[1].args, ["--acp"]);
        assert_eq!(found[2].args, ["-x"]);
        assert!(
            found
                .iter()
                .all(|a| a.source == Source::Path && a.version.is_none())
        );

        // ⚠ What was known stays where nothing better comes: with no network,
        // from what is no registry, and from one with nothing for this computer.
        let elsewhere = json!({"agents":[{"id":"distant", "name":"Distant", "version":"1.0.0",
            "distribution":{"binary":{"other":{"cmd":"./runner"}}}}]});
        let elsewhere = elsewhere.to_string();
        let away = |_: &str| -> Result<&[u8]> { bail!("no network") };
        assert!(read_now(&roots, away).is_err());
        for (index, read) in [
            ("<html>", false),
            (r#"{"agents":[]}"#, false),
            (&elsewhere, true),
        ] {
            let listed = read_now(&roots, |_| Ok(index.as_bytes()));
            assert_eq!(listed.is_ok(), read, "{index}");
            assert_eq!(scan(&roots, &[]), found, "{index}");
        }
    }

    /// What the registry has is all listed: with how it is installed, or why it
    /// is not. ⚠ Left out, an agent looks as if the registry had none.
    #[test]
    fn the_list_says_what_cannot_be_installed_and_why() {
        let named = |id: &str, distribution: Value| {
            let mut entry = agent(distribution);
            id.clone_into(&mut entry.id);
            entry
        };
        let build = |more: Value| {
            let mut build = json!({"archive": "https://example.org/a.tar.gz", "cmd": "./a"});
            build
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            json!({"binary": {platform(): build}})
        };
        let hash = "0".repeat(64);
        let listed = listing(&[
            named("one", build(json!({"sha256": hash}))),
            named("two", build(json!({}))),
            named("three", json!({"npx": {"package": "tool@1.2.3"}})),
            named(
                "four",
                json!({"binary": {"other-os": {"archive": "https://example.org/a", "cmd": "a"}}}),
            ),
            named(
                "five",
                build(json!({"sha256": hash, "archive": "https://example.org/a.dmg"})),
            ),
        ]);
        let found: Vec<String> = listed
            .iter()
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
        assert_eq!(
            found,
            [
                format!("ACP Registry for {}", platform()).as_str(),
                "one Example 1.2.3 binary",
                "three Example 1.2.3 npm",
                "Not installed by Telmoni on this computer",
                "two Example 1.2.3 the registry has no SHA-256 to check its build by",
                &format!("four Example 1.2.3 it has no build for {}", platform()),
                "five Example 1.2.3 its build is of a kind the registry does not have: a.dmg",
                "Install one of these yourself, then add it: telmoni agent add <ID>, or where a scan \
                 does not find it, telmoni agent add <ID> --command <PATH> -- <ARGS>",
                "Install one with: telmoni agent install <ID>",
            ]
        );
    }
}
