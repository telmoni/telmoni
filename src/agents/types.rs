use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{SLUG_MAX, is_executable, is_slug, shown};

/// Where a scan looks, as `main` read them from the environment.
#[derive(Debug, Clone, Default)]
pub struct Roots {
    /// The directories of `PATH`, in order.
    pub path: Vec<PathBuf>,
    /// The folder `agent install` puts agents in.
    pub installed: Option<PathBuf>,
    /// The registry `agent registry` and `agent install` read.
    pub registry: String,
}

/// Where an agent was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Path,
    /// Put in this CLI's folder by `agent install`.
    Installed,
    /// Named by the person, with `agent add --command`.
    ByHand,
}

impl Source {
    /// The source as a scan names it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Path => "PATH",
            Self::Installed => "registry",
            Self::ByHand => "you",
        }
    }
}

/// An agent found on this machine, and how it is started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub source: Source,
}

impl Agent {
    pub(crate) fn program(&self) -> std::process::Command {
        let mut program = std::process::Command::new(&self.command);
        program.args(&self.args).envs(&self.env);
        program
    }

    /// The command as shown to the person, with credentials withheld.
    pub fn command_line(&self) -> String {
        let mut line = shown(&self.command.to_string_lossy());
        for arg in &self.args {
            line.push(' ');
            line.push_str(&shown(arg));
        }
        line
    }
}

/// An agent the person named themselves: any program that speaks the
/// protocol, wherever it is installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByHand {
    pub id: String,
    pub command: PathBuf,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

impl ByHand {
    /// A hand-edited command must pass the same checks as one added at the terminal.
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            is_slug(&self.id),
            "an agent's id is lowercase letters and digits in runs joined by single hyphens, at most {SLUG_MAX} characters"
        );
        anyhow::ensure!(
            self.command.is_absolute(),
            "--command takes an absolute path"
        );
        anyhow::ensure!(
            self.args.iter().all(|arg| !arg.contains('\0')),
            "an agent argument cannot contain a NUL byte"
        );
        anyhow::ensure!(
            is_executable(&self.command),
            "{} is not a program this machine can run",
            shown(&self.command.to_string_lossy())
        );
        Ok(())
    }
}

/// An agent the registry offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offered {
    pub id: String,
    pub name: String,
    pub version: String,
    pub way: Way,
    pub env: BTreeMap<String, String>,
}

/// How an offered agent is installed on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    /// A build for this machine, checked against its SHA-256.
    Build {
        archive: String,
        sha256: String,
        command: PathBuf,
        args: Vec<String>,
    },
    /// A package npm installs.
    Npm { npx: Value },
    /// A build with no SHA-256, and no package: never installed unchecked.
    Unchecked,
    /// Unusable launch metadata in the registry.
    Invalid(&'static str),
    /// A Python package uv runs, which this CLI does not install.
    Uvx,
    /// Nothing for this machine.
    Elsewhere,
}

impl Way {
    /// The way as `agent registry` lists it.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Build { .. } => "download",
            Self::Npm { .. } => "npm",
            Self::Invalid(reason) => reason,
            Self::Unchecked => "no checksum",
            Self::Uvx => "uvx only",
            Self::Elsewhere => "not for this machine",
        }
    }
}
