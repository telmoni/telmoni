//! Configuration management for the Telmoni CLI.

use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::agents::ByHand;
use crate::output::has_token;
use crate::storage::{io_step, lock_for, remove_stale_siblings, write_replacing};
use crate::transport::{is_loopback_host, loggable_url};

/// CLI configuration file structure (`config.json` in the configuration directory).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    pub endpoint: Option<String>,
    pub output_format: Option<String>,
    /// The ID shown by `status` and marked by `workspaces`.
    pub workspace: Option<String>,
    /// The ids of the agents added with `agent add`, in the order added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
    /// Agents named with `agent add --command`: how each is started.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_commands: Vec<ByHand>,
}

impl Config {
    fn add_agent(&mut self, id: &str) -> bool {
        if self.agents.iter().any(|added| added == id) {
            return false;
        }
        self.agents.push(id.to_owned());
        true
    }

    /// A hand-edited endpoint needs the same check before it reaches stdout.
    pub(crate) fn displayed_endpoint(&self) -> Result<Option<&str>> {
        if let Some(value) = &self.endpoint {
            normalize_endpoint_url(value)
                .map_err(|why| anyhow!("the endpoint from the configuration file {why}"))?;
        }
        Ok(self.endpoint.as_deref())
    }

    /// What `key` holds, as `config get` and `config list` both show it.
    pub(crate) fn value(&self, key: ConfigKey) -> Result<Option<&str>> {
        Ok(match key {
            ConfigKey::Endpoint => self.displayed_endpoint()?,
            ConfigKey::OutputFormat => self.output_format.as_deref(),
            ConfigKey::Workspace => self.workspace.as_deref(),
        })
    }
}

/// The keys `config get` and `config set` take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
#[value(rename_all = "snake_case")]
pub enum ConfigKey {
    /// The deployment `login` signs in at when no flag or `TELMONI_ENDPOINT` names one; else the default.
    Endpoint,
    /// The output format (unread today).
    OutputFormat,
    /// The ID shown by `status` and marked by `workspaces`.
    Workspace,
}

impl ConfigKey {
    /// The key's name, as the command line spells it.
    pub fn name(self) -> String {
        clap::ValueEnum::to_possible_value(&self)
            .map_or_default(|value| value.get_name().to_owned())
    }
}

/// Only a bare address needs a scheme inferred from its host.
fn normalize_endpoint_url(value: &str) -> Result<Option<String>, &'static str> {
    let value = value.trim();
    if value.trim_end_matches('/').is_empty() {
        return Ok(None);
    }
    let authority_or_scheme = value.split('/').next().unwrap_or_default();
    if authority_or_scheme.ends_with(':') {
        return saved_endpoint(value).map(Some);
    }
    let url = reqwest::Url::parse(&format!("http://{value}")).map_err(|_| NOT_A_URL)?;
    let scheme = if url.host_str().is_some_and(is_loopback_host) {
        "http"
    } else {
        "https"
    };
    saved_endpoint(&format!("{scheme}://{value}")).map(Some)
}

/// The endpoint a command that holds no stored credentials talks to, in
/// precedence order: the `--endpoint` flag, then `TELMONI_ENDPOINT` (read by
/// `main` and passed in as `env_value`), then the config file, then
/// [`DEFAULT_ENDPOINT`]. Pure, so it is testable.
pub fn resolve_endpoint(
    flag: Option<&str>,
    env_value: Option<&str>,
    config: &Config,
) -> Result<String> {
    resolve_endpoint_or_saved(flag, env_value, config, None)
}

/// [`resolve_endpoint`], falling back to `saved`, the endpoint a saved
/// session was made against: signing in again needs it named no more.
pub fn resolve_endpoint_or_saved(
    flag: Option<&str>,
    env_value: Option<&str>,
    config: &Config,
    saved: Option<&str>,
) -> Result<String> {
    if let Some(endpoint) = named_endpoint(flag, env_value, config, saved)? {
        return Ok(endpoint);
    }
    first_endpoint(&[(Some(DEFAULT_ENDPOINT), "the default")])?
        .context("the default endpoint is blank")
}

/// The endpoint the flag, `TELMONI_ENDPOINT`, the config file or `saved`
/// names, in that order; none where none does, as the default is not named.
pub fn named_endpoint(
    flag: Option<&str>,
    env_value: Option<&str>,
    config: &Config,
    saved: Option<&str>,
) -> Result<Option<String>> {
    // clap fills `--endpoint` from `TELMONI_ENDPOINT` too, so the first
    // source cannot tell the two apart.
    first_endpoint(&[
        (flag, "--endpoint or TELMONI_ENDPOINT"),
        (env_value, "TELMONI_ENDPOINT"),
        (config.endpoint.as_deref(), "the configuration file"),
        (saved, "the saved session"),
    ])
}

/// The first of `sources` that holds an endpoint, logged with its source.
fn first_endpoint(sources: &[(Option<&str>, &str)]) -> Result<Option<String>> {
    for &(value, source) in sources {
        if let Some(value) = value
            && let Some(endpoint) = normalize_endpoint_url(value)
                .map_err(|why| anyhow!("the endpoint from {source} {why}"))?
        {
            debug!(endpoint = %loggable_url(&endpoint), source, "endpoint");
            return Ok(Some(endpoint));
        }
    }
    Ok(None)
}

/// Where `login` signs in when nothing names a deployment. ⚠ The owner's
/// local server until the release, which the release workflow refuses.
pub const DEFAULT_ENDPOINT: &str = "http://localhost:3001";

/// A login must keep an absolute base URL safe to append lane paths to.
pub(crate) fn saved_endpoint(value: &str) -> Result<String, &'static str> {
    let (scheme, address) = value.split_once("://").ok_or(NOT_A_URL)?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || address.is_empty()
        || address.starts_with('/')
        || value.contains('\\')
        || value.chars().any(char::is_control)
    {
        return Err(NOT_A_URL);
    }
    let url = reqwest::Url::parse(value).map_err(|_| NOT_A_URL)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(HOLDS_CREDENTIALS);
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("has a query or fragment: name the deployment's base URL without them");
    }
    // Resolution can remove path segments that config still stores and echoes.
    if has_token(value) || has_token(url.as_str()) {
        return Err(
            "appears to contain a token: name the deployment's base URL without credentials",
        );
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// Why an endpoint with a user or a password in it is refused.
const HOLDS_CREDENTIALS: &str = "has a user or password in it, which the platform refuses \
    beside the session: name the deployment's URL without them";

/// Why an endpoint that does not parse is refused, unquoted.
const NOT_A_URL: &str = "is not a URL with an HTTP or HTTPS host, such as \
    https://telmoni.example.com";

/// Loads the configuration file at `path`; a missing one is the default.
pub fn load_config(path: &Path) -> Result<Config> {
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            debug!(path = %path.display(), "no configuration file");
            return Ok(Config::default());
        }
        Err(err) => return Err(io_step("reading config file from", path, err)),
    };

    let config: Config = serde_json::from_str(&contents)
        .with_context(|| format!("parsing config file from {}", path.display()))?;

    Ok(config)
}

/// Hold the lock from read through replacement. A no-op leaves the file alone.
fn update_config(path: &Path, change: impl FnOnce(&mut Config) -> Result<bool>) -> Result<bool> {
    let _lock = lock_for(path)?;
    remove_stale_siblings(path);
    let mut config = load_config(path)?;
    if !change(&mut config)? {
        return Ok(false);
    }
    let json = serde_json::to_string_pretty(&config).context("serializing config")?;
    write_replacing(path, json.as_bytes(), 0o666)?;
    Ok(true)
}

/// Gets a specific config key's value from the file at `path`.
pub fn get_config_value(path: &Path, key: ConfigKey) -> Result<Option<String>> {
    Ok(load_config(path)?.value(key)?.map(str::to_owned))
}

/// Sets a specific config key's value in the file at `path`.
pub fn set_config_value(path: &Path, key: ConfigKey, value: &str) -> Result<()> {
    update_config(path, |config| {
        match key {
            ConfigKey::Endpoint => {
                normalize_endpoint_url(value).map_err(|why| anyhow!("the endpoint {why}"))?;
                config.endpoint = Some(value.to_string());
            }
            ConfigKey::OutputFormat => config.output_format = Some(value.to_string()),
            ConfigKey::Workspace => {
                if !is_workspace_id(value) {
                    bail!("use the workspace ID exactly as `telmoni workspaces` lists it");
                }
                config.workspace = Some(value.to_owned());
            }
        }
        Ok(true)
    })?;
    Ok(())
}

/// A copied ID must keep the spelling the console uses in links.
fn is_workspace_id(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
        })
}

/// Adds `id` to the agents in the file at `path`; false if it was there.
pub fn add_agent(path: &Path, id: &str) -> Result<bool> {
    update_config(path, |config| Ok(config.add_agent(id)))
}

/// Removes `id` from the agents in the file at `path`; false if it was not there.
pub fn remove_agent(path: &Path, id: &str) -> Result<bool> {
    update_config(path, |config| {
        let before = config.agents.len();
        config.agents.retain(|added| added != id);
        if config.agents.len() == before {
            return Ok(false);
        }
        config.agent_commands.retain(|named| named.id != id);
        Ok(true)
    })
}

/// Adds `named` to the agents in the file at `path`, in place of any with
/// its id that was named before.
pub fn add_agent_by_hand(path: &Path, named: ByHand) -> Result<()> {
    update_config(path, |config| {
        config.add_agent(&named.id);
        config.agent_commands.retain(|known| known.id != named.id);
        config.agent_commands.push(named);
        Ok(true)
    })?;
    Ok(())
}
