//! `telmoni config` command.

use std::path::Path;

use anyhow::Result;
use clap::{Args, Subcommand};

use crate::config::{ConfigKey, get_config_value, load_config, set_config_value};
use crate::transport::printable;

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
            let endpoint = shown(config.displayed_endpoint()?, NOT_SET);
            say!("Telmoni CLI Configuration");
            say!("-------------------------");
            say!("  endpoint:      {endpoint}");
            say!(
                "  output_format: {}",
                shown(config.output_format.as_deref(), "(default: text)")
            );
            say!(
                "  workspace:     {}",
                shown(config.workspace.as_deref(), NOT_SET)
            );
        }
    }
    Ok(())
}
