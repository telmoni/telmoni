//! `telmoni config` command.

use std::path::Path;

use anyhow::Result;
use clap::{Args, Subcommand, ValueEnum};

use crate::config::{ConfigKey, get_config_value, load_config, set_config_value};
use crate::output::printable;

/// Arguments for `telmoni config`.
#[derive(Debug, Args)]
pub struct ConfigArgs {
    #[command(subcommand)]
    pub command: ConfigSubcommand,
}

#[derive(Debug, Subcommand)]
pub enum ConfigSubcommand {
    /// Get a configuration parameter.
    Get {
        /// The setting key.
        key: ConfigKey,
    },
    /// Set a configuration parameter.
    Set {
        /// The setting key.
        key: ConfigKey,
        /// The value to assign.
        value: String,
    },
    /// List the settings and their current values.
    List,
}

/// A stored value as it is shown: a hand-edited file may hold anything.
fn shown(value: Option<&str>, unset: &str) -> String {
    value.map_or_else(|| unset.to_owned(), printable)
}

/// What an unset key reads as.
const NOT_SET: &str = "(not set)";

/// Executes the `telmoni config` command against the configuration file at
/// `path`.
pub fn execute(args: ConfigArgs, path: &Path) -> Result<()> {
    match args.command {
        ConfigSubcommand::Get { key } => {
            say!(
                "{}",
                shown(get_config_value(path, key)?.as_deref(), NOT_SET)
            );
        }
        ConfigSubcommand::Set { key, value } => {
            set_config_value(path, key, &value)?;
            say!("✓ Set {} = {}", key.name(), printable(&value));
        }
        ConfigSubcommand::List => {
            let config = load_config(path)?;
            // Read whole first: a value that cannot be shown prints nothing.
            let rows = ConfigKey::value_variants()
                .iter()
                .map(|&key| {
                    let unset = match key {
                        ConfigKey::OutputFormat => "(default: text)",
                        _ => NOT_SET,
                    };
                    Ok((format!("{}:", key.name()), shown(config.value(key)?, unset)))
                })
                .collect::<Result<Vec<_>>>()?;
            say!("Telmoni CLI Configuration");
            say!("-------------------------");
            for (named, value) in rows {
                say!("  {named:<15}{value}");
            }
        }
    }
    Ok(())
}
