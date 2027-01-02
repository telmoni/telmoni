//! `telmoni`: one chat in the terminal shared by the coding agents on this
//! computer, and the commands that operate a Telmoni server.

mod commands;
mod server;
mod settings;

use std::{ffi::OsString, process::ExitCode};

use clap::{CommandFactory, Parser, Subcommand, error::ErrorKind};
use uuid::Uuid;

use server::{api, origin::Origin};
use telmoni::{keeper, tui::terminal};

#[derive(Parser)]
#[command(name = "telmoni", version, about)]
struct Cli {
    /// The server for the commands that use one, by default the last signed in to
    #[arg(long, global = true, env = "TELMONI_HOST", value_name = "HOST")]
    host: Option<OsString>,
    /// Without one, opens the chat
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Chat with the agents you added, in this folder: what `telmoni` alone does
    Chat {
        /// Print the chat line by line instead of using the interactive screen
        #[arg(long)]
        lines: bool,
        /// The agent to start with, by default the first you added
        #[arg(long, value_name = "ID")]
        agent: Option<String>,
    },
    /// List the chats held in this folder, or reopen one
    Resume {
        /// Print the chat line by line instead of using the interactive screen
        #[arg(long)]
        lines: bool,
        /// The chat to reopen, as `telmoni resume` lists it
        chat: Option<String>,
        /// The agent to reopen it with, by default the last that worked in it
        #[arg(long, value_name = "ID")]
        agent: Option<String>,
    },
    /// Find what was said in your chats, in every folder
    Search {
        /// What to look for: a message has to hold all of it
        #[arg(required = true, value_name = "WORDS")]
        words: Vec<String>,
    },
    /// Delete a chat's record and its snapshots of your files
    Forget {
        /// The chat, as `telmoni resume` lists it
        chat: String,
    },
    /// Find, install and choose coding agents
    #[command(subcommand)]
    Agent(commands::agent::AgentCommand),
    /// Starts an agent, and ends all it started once the chat is over
    #[command(name = keeper::KEEP_COMMAND, hide = true)]
    Keep {
        #[arg(last = true)]
        agent: Vec<OsString>,
    },
    /// Sign in to a server, by default cloud.telmoni.com
    Login {
        /// Your own server's address, such as telmoni.example.com
        #[arg(value_name = "HOST")]
        server: Option<Origin>,
        /// Show a code to enter in a browser, which can be on another computer
        #[arg(long)]
        device: bool,
    },
    /// End the session and forget it on this computer
    Logout {
        /// The server to sign out of, by default the current one
        #[arg(value_name = "HOST")]
        server: Option<Origin>,
    },
    /// Show who is signed in, and to which server
    Whoami,
    /// List, create, select and delete workspaces
    #[command(subcommand)]
    Workspace(Workspace),
    /// Manage the selected workspace's API keys
    #[command(subcommand)]
    ApiKey(ApiKey),
}

#[derive(Subcommand)]
enum Workspace {
    /// List your workspaces, the selected one starred
    List,
    /// Create a workspace and select it
    New { name: String },
    /// Choose the workspace other commands act on
    Select {
        #[arg(value_name = "NAME|ID")]
        workspace: String,
    },
    /// Show the selected workspace
    Show,
    /// Delete a workspace you own and everything in it
    Delete {
        #[arg(value_name = "NAME|ID")]
        workspace: String,
        /// Delete without asking for its name
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum ApiKey {
    /// List the IDs of the active keys
    List,
    /// Issue a key: its secret goes to stdout, this once
    Create,
    /// Revoke a key
    Revoke { id: Uuid },
}

/// Nobody is signed in, or the session has ended.
const SIGNED_OUT: u8 = 4;

/// What a command that needs no server ended with.
fn local(done: anyhow::Result<()>) -> Result<(), api::Error> {
    done.map_err(|why| api::Error::Other(format!("{why:#}")))
}

/// The server in `--host` or `TELMONI_HOST`, read only for a command that
/// uses one: a wrong address must not stop a chat, which needs no server.
fn server_named(host: Option<OsString>) -> Option<Origin> {
    let host = host?;
    let host = host.to_string_lossy();
    match host.parse() {
        Ok(server) => Some(server),
        Err(why) => Cli::command()
            .error(
                ErrorKind::ValueValidation,
                format!("invalid value '{host}' for '--host <HOST>': {why}"),
            )
            .exit(),
    }
}

fn main() -> ExitCode {
    let Cli { host, command } = Cli::parse();
    let command = match command {
        Some(command) => command,
        None if terminal::supported() => Command::Chat {
            lines: false,
            agent: None,
        },
        // A script that forgets the command must never send its input to an
        // agent. Clap counts TELMONI_HOST as an argument even in a bare call.
        None => {
            eprintln!("{}", Cli::command().render_help());
            return ExitCode::from(2);
        }
    };
    let host = || server_named(host);
    let done = match command {
        Command::Keep { agent } => {
            keeper::keep(&agent);
            Ok(())
        }
        Command::Chat { agent, lines } => local(commands::chat::execute(agent.as_ref(), !lines)),
        Command::Resume { chat, agent, lines } => {
            local(commands::chat::resume(chat, agent.as_ref(), !lines))
        }
        Command::Search { words } => local(commands::search::execute(&words)),
        Command::Forget { chat } => local(commands::chat::forget(&chat)),
        Command::Agent(command) => local(commands::agent::execute(command)),
        // A server named twice is still read twice: a wrong address is said.
        Command::Login { server, device } => commands::server::login(server.or(host()), device),
        Command::Logout { server } => commands::server::logout(server.or(host())),
        Command::Whoami => commands::server::whoami(host()),
        Command::Workspace(command) => match command {
            Workspace::List => commands::server::list_workspaces(host()),
            Workspace::New { name } => commands::server::new_workspace(host(), &name),
            Workspace::Select { workspace } => {
                commands::server::select_workspace(host(), &workspace)
            }
            Workspace::Show => commands::server::show_workspace(host()),
            Workspace::Delete { workspace, force } => {
                commands::server::delete_workspace(host(), &workspace, force)
            }
        },
        Command::ApiKey(command) => match command {
            ApiKey::List => commands::server::list_keys(host()),
            ApiKey::Create => commands::server::create_key(host()),
            ApiKey::Revoke { id } => commands::server::revoke_key(host(), id),
        },
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            commands::warn(&error);
            match error {
                api::Error::SignedOut(_) => ExitCode::from(SIGNED_OUT),
                _ => ExitCode::FAILURE,
            }
        }
    }
}
