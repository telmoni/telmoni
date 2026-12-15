//! Telmoni's command-line entry point for terminal chats and ACP editor threads.

#![forbid(unsafe_code)]

use std::io::{BufRead, IsTerminal};
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use tracing_subscriber::{EnvFilter, fmt};

use telmoni::acp;
use telmoni::agents::Roots;
use telmoni::auth::{CredentialsStore, NotSignedIn, SessionEnded};
use telmoni::chat::Event;
use telmoni::commands::{agent, chat, check, config_cmd, eval, login, logout, status, workspaces};
use telmoni::config::{Config, load_config};
use telmoni::transport::ReqwestTransport;

#[derive(Parser)]
#[command(
    name = "telmoni",
    version,
    about = "Work with your coding agents in one conversation",
    long_about = "Work with your installed coding agents in one conversation, in the terminal or in an ACP editor.\n\n\
                  Find agents with `telmoni agent scan`, choose one with `telmoni agent add <ID>` \
                  or install one from the ACP registry with `telmoni agent install <ID>` (`telmoni agent registry` lists them), then run `telmoni` in your project folder to start chatting. Your agents use their \
                  existing sign-ins."
)]
struct Cli {
    #[arg(short, long, global = true, help = "Enable verbose debug logging")]
    verbose: bool,

    /// With no command, a chat with the first agent you added.
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Start a chat in this folder with the agents you added (the default command).
    Chat(chat::ChatArgs),

    /// Find the coding agents on this machine, and choose the ones to use.
    Agent(agent::AgentArgs),

    /// Connect an ACP editor to your coding agents.
    ///
    /// The editor starts this command over standard input and output. Each thread gets its own chat.
    Acp,

    /// List the chats held in this folder, or reopen one.
    Resume(chat::ResumeArgs),

    /// Have an agent check your uncommitted changes, and print what it finds.
    #[command(
        after_help = "Exit status: 0 nothing found, 3 findings, 5 the change was not checked, \
                      1 any other failure."
    )]
    Check(check::CheckArgs),

    /// Give a task to several agents or models, each in a copy of its own, and compare them.
    Eval(eval::EvalArgs),

    /// Delete a chat's record, snapshots of your files and runs' copies, from any folder.
    Forget {
        /// The chat, as `telmoni resume` lists it in the folder it started in.
        chat: String,
    },

    /// Manage local Telmoni configuration.
    Config(config_cmd::ConfigArgs),

    /// Sign in to a Telmoni server for workspace access.
    ///
    /// Confirm the code in your browser. Chats, reviews and evaluations work without this login.
    Login(login::LoginArgs),

    /// List your workspaces on the server you signed in to.
    Workspaces,

    /// Show your server sign-in status and selected workspace.
    Status(status::StatusArgs),

    /// Alias for status.
    Whoami(status::StatusArgs),

    /// End your server session and clear the saved login.
    Logout,

    /// Ends an agent's processes if the CLI that started it dies.
    #[command(name = acp::WATCH_COMMAND, hide = true)]
    Watch { group: u32 },
}

fn main() {
    let cli = Cli::parse();
    let cmd = cli.cmd.unwrap_or(Cmd::Chat(chat::ChatArgs::default()));
    // A watcher must work even when there are no threads left for a runtime.
    if let Cmd::Watch { group } = cmd {
        acp::watch(group, std::io::stdin());
        return;
    }
    run(cmd, cli.verbose);
}

#[tokio::main]
async fn run(cmd: Cmd, verbose: bool) {
    let colour = logging(verbose);
    let telmoni_dir = config_dir();
    let config_path = telmoni_dir.join("config.json");

    if matches!(cmd, Cmd::Acp) {
        if let Err(error) = editor_served(&config_path, &telmoni_dir).await {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }

    let config = match cmd {
        // These commands need their own read, under the writer lock for updates.
        Cmd::Config(_) | Cmd::Agent(_) => Config::default(),
        _ => load_config(&config_path).unwrap_or_else(|e| {
            eprintln!("note: could not load config file: {e}");
            Config::default()
        }),
    };
    // Somebody to ask: a person types on one and reads the other.
    let at_terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();

    let here = Here {
        config: &config,
        config_path: &config_path,
        telmoni_dir: &telmoni_dir,
        at_terminal,
        colour,
    };
    match command(cmd, &here).await {
        Err(e) => {
            eprintln!("{e}");
            // No session to act with: a script signs in rather than retrying.
            let code = if e.is::<NotSignedIn>() || e.is::<SessionEnded>() {
                4
            } else {
                1
            };
            std::process::exit(code);
        }
        Ok(0) => {}
        Ok(status) => std::process::exit(status),
    }
}

/// Starts the log on stderr: whether it, and a chat, take colour.
fn logging(verbose: bool) -> bool {
    // The protocol's SDK is kept out of the log: its lines would cross a chat.
    let filter = if verbose {
        EnvFilter::new("telmoni=debug,agent_client_protocol=off,info")
    } else {
        EnvFilter::new("telmoni=info,agent_client_protocol=off,warn")
    };

    // Colour only on a terminal, and not under NO_COLOR, as clap's help: -v
    // is for CI logs as much as for people.
    let colour = std::io::stderr().is_terminal()
        && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
    let _ = fmt()
        .with_env_filter(filter)
        .with_target(false)
        .without_time()
        .with_ansi(colour)
        .with_writer(std::io::stderr)
        .try_init();
    colour
}

/// The directory the settings, the saved login and the chats are kept in,
/// or the process ends saying why there is none.
fn config_dir() -> PathBuf {
    // ⚠ Never a path resolved against the working directory, so
    // TELMONI_CONFIG_DIR takes an absolute path alone: the configuration file
    // names the endpoint a session is sent to, so a checkout the CLI runs in
    // could send it to a host of its choosing, and a login there would leave
    // the session in that checkout.
    let named = match std::env::var_os("TELMONI_CONFIG_DIR") {
        // Not UTF-8 is a path all the same, never passed over for the default.
        Some(dir) if dir.to_str().is_none() => Some(PathBuf::from(dir)),
        _ => env_var("TELMONI_CONFIG_DIR").map(|dir| PathBuf::from(dir.trim())),
    };
    match named {
        Some(dir) if dir.is_absolute() => dir,
        Some(_) => {
            eprintln!("TELMONI_CONFIG_DIR must be an absolute path");
            std::process::exit(1);
        }
        // A relative HOME gives a relative directory here.
        None => match dirs::config_dir().filter(|dir| dir.is_absolute()) {
            Some(config_dir) => config_dir.join("telmoni"),
            None => {
                eprintln!(
                    "no configuration directory for Telmoni settings and chat records. \
                     Set HOME or TELMONI_CONFIG_DIR to an absolute path."
                );
                std::process::exit(1);
            }
        },
    }
}

/// Serves the chat to an editor over the protocol, on standard input and output.
async fn editor_served(
    config_path: &std::path::Path,
    telmoni_dir: &std::path::Path,
) -> anyhow::Result<()> {
    let config = load_config(config_path)?;
    chat::acp(
        std::io::stdin(),
        std::io::stdout(),
        agent_roots(telmoni_dir),
        config,
        Some(std::env::current_exe()?),
        (telmoni_dir.join(CHATS), telmoni_dir.join(MEMORIES)),
        git_environment(),
    )
    .await
}

/// What a command is run with, read at the edge.
struct Here<'a> {
    config: &'a Config,
    config_path: &'a std::path::Path,
    telmoni_dir: &'a std::path::Path,
    at_terminal: bool,
    colour: bool,
}

/// Runs `cmd`: what a command that succeeded still ends with, when not zero.
async fn command(cmd: Cmd, here: &Here<'_>) -> anyhow::Result<i32> {
    let Here {
        config,
        config_path,
        telmoni_dir,
        at_terminal,
        colour,
    } = *here;
    // Local commands must still work if the platform client cannot start.
    let transport = ReqwestTransport::new;
    let store = || {
        // A Keychain dialog needs someone at the terminal to answer it.
        CredentialsStore::system(
            telmoni_dir.join("credentials.json"),
            std::io::stderr().is_terminal(),
        )
    };
    let endpoint = || env_var("TELMONI_ENDPOINT");
    let mut status = 0;
    match cmd {
        Cmd::Login(args) => {
            login::execute(
                args,
                &transport()?,
                &store(),
                config,
                endpoint(),
                tokio::time::sleep,
                |address| offer_browser(address, at_terminal),
            )
            .await
        }
        Cmd::Logout => logout::execute(&transport()?, &store()).await,
        Cmd::Status(args) | Cmd::Whoami(args) => {
            status::execute(args, &transport()?, &store(), config, endpoint()).await
        }
        Cmd::Workspaces => workspaces::execute(&transport()?, &store(), config).await,
        Cmd::Config(args) => config_cmd::execute(args, config_path),
        Cmd::Agent(args) => {
            let watch = matches!(args.command, agent::AgentCommand::List(_))
                .then(std::env::current_exe)
                .transpose()?;
            agent::execute(
                args,
                &agent_roots(telmoni_dir),
                config_path,
                watch.as_deref(),
            )
            .await
        }
        Cmd::Chat(args) => chat_here(Opened::New(args), config, telmoni_dir, at_terminal, colour),
        Cmd::Resume(args) => chat_here(
            Opened::Again(args),
            config,
            telmoni_dir,
            at_terminal,
            colour,
        ),
        Cmd::Forget { chat } => chat::forget(&chat, &telmoni_dir.join(CHATS)),
        Cmd::Check(args) => {
            check_here(args, config, telmoni_dir, at_terminal).map(|ended| status = ended.status())
        }
        Cmd::Eval(args) => eval_here(args, config, telmoni_dir, at_terminal, colour),
        Cmd::Watch { .. } | Cmd::Acp => Ok(()),
    }?;
    Ok(status)
}

fn editable(term: Option<&str>) -> bool {
    !term.is_some_and(|term| {
        ["dumb", "cons25", "emacs"]
            .iter()
            .any(|name| term.eq_ignore_ascii_case(name))
    })
}

#[test]
fn unsuitable_terminals_keep_line_input() {
    for term in ["dumb", "CONS25", "Emacs"] {
        assert!(!editable(Some(term)));
    }
    assert!(editable(None));
    assert!(editable(Some("xterm-256color")));
}

/// A chat in the working directory, its lines read from standard input on a
/// thread of their own so the agent is drawn while the person types.
fn chat_here(
    opened: Opened,
    config: &Config,
    telmoni_dir: &std::path::Path,
    at_terminal: bool,
    colour: bool,
) -> anyhow::Result<()> {
    let cwd = std::env::current_dir()?;
    let binary = std::env::current_exe()?;
    let (sender, events) = std::sync::mpsc::channel();
    let edit = cfg!(unix)
        && at_terminal
        && std::io::stdout().is_terminal()
        && editable(env_var("TERM").as_deref());
    if let Opened::Begun(line) = &opened {
        if !edit {
            anyhow::bail!(
                "this asks for a yes before anything starts: run it at an interactive terminal"
            );
        }
        // Before anything the person types.
        sender.send(Event::Line(line.clone()))?;
    }
    let editor_active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    interrupts(sender.clone(), editor_active.clone())?;
    if !edit {
        typed_lines(sender.clone());
    }
    let edge = chat::Edge {
        editor_active: edit.then_some(editor_active),
        git_environment: git_environment(),
        cwd: &cwd,
        binary: Some(&binary),
        sender,
        events,
        at_terminal,
        colour,
        chats: Some(telmoni_dir.join(CHATS)),
        evaluations: Some(telmoni_dir.join(EVALUATIONS)),
        memories: Some(telmoni_dir.join(MEMORIES)),
    };
    let roots = agent_roots(telmoni_dir);
    let args = match opened {
        Opened::New(args) => args,
        Opened::Again(args) => return chat::resume(args, &roots, config, edge),
        Opened::Begun(_) => chat::ChatArgs::default(),
    };
    chat::execute(args, &roots, config, edge)
}

/// The folder this machine's chats are recorded in.
const CHATS: &str = "chats";

/// The file this machine's evaluations are recorded in, beside the chats.
const EVALUATIONS: &str = "evaluations.jsonl";

/// The file this machine's memories are recorded in, beside the chats.
const MEMORIES: &str = "memories.jsonl";

/// The folder `agent install` puts agents in, beside the chats.
const AGENTS: &str = "agents";

/// `telmoni eval`: an evaluation begun in a new chat in the working
/// directory, or this folder's record of them.
fn eval_here(
    args: eval::EvalArgs,
    config: &Config,
    telmoni_dir: &std::path::Path,
    at_terminal: bool,
    colour: bool,
) -> anyhow::Result<()> {
    let cwd = std::env::current_dir()?;
    let record = telmoni_dir.join(EVALUATIONS);
    match args.cmd {
        Some(eval::EvalCmd::List) => eval::list(&record, &cwd),
        Some(eval::EvalCmd::Show { evaluation }) => {
            eval::show(&record, &telmoni_dir.join(CHATS), &cwd, evaluation)
        }
        None => {
            let line = eval::asked(args.task.as_deref(), args.models.as_deref())?;
            chat_here(
                Opened::Begun(line),
                config,
                telmoni_dir,
                at_terminal,
                colour,
            )
        }
    }
}

/// A check of the working directory's files: the answer to its question is
/// read from standard input on a thread of its own, so a Ctrl-C is heard
/// while the checker works.
fn check_here(
    args: check::CheckArgs,
    config: &Config,
    telmoni_dir: &std::path::Path,
    at_terminal: bool,
) -> anyhow::Result<check::Outcome> {
    let cwd = std::env::current_dir()?;
    let binary = std::env::current_exe()?;
    let (sender, events) = std::sync::mpsc::channel();
    let editing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    interrupts(sender.clone(), editing)?;
    typed_lines(sender.clone());
    let edge = check::Edge {
        cwd: &cwd,
        binary: Some(&binary),
        sender,
        events,
        at_terminal,
        git_environment: git_environment(),
        memories: Some(telmoni_dir.join(MEMORIES)),
    };
    check::execute(args, &agent_roots(telmoni_dir), config, edge)
}

/// Sends each line of standard input to `typed`, then that it ended, from
/// a thread of its own.
fn typed_lines(typed: std::sync::mpsc::Sender<Event>) {
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut line = Vec::new();
        // Bytes, not text: a byte that is no UTF-8 must not end the chat.
        while stdin
            .read_until(b'\n', &mut line)
            .is_ok_and(|read| read > 0)
        {
            let text = String::from_utf8_lossy(&line);
            let text = text.trim_end_matches(['\n', '\r']).to_owned();
            if typed.send(Event::Line(text)).is_err() {
                return;
            }
            line.clear();
        }
        let _ = typed.send(Event::InputClosed);
    });
}

/// What Git needs of the environment to honour the person's ignore rules
/// where it lists the files of a folder, and nothing else of it.
fn git_environment() -> Vec<(&'static str, std::ffi::OsString)> {
    [
        "HOME",
        "XDG_CONFIG_HOME",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "GIT_CONFIG_NOSYSTEM",
    ]
    .into_iter()
    .filter_map(|key| std::env::var_os(key).map(|value| (key, value)))
    .collect()
}

/// A chat begun, or one reopened.
enum Opened {
    New(chat::ChatArgs),
    Again(chat::ResumeArgs),
    /// A new chat that begins with this line, typed for the person.
    Begun(String),
}

/// Sends each Ctrl-C to the chat as an interrupt, where it stops the turn
/// and then the chat, in place of ending the CLI where it stands. The agent
/// is in a process group of its own, so the key reaches the CLI alone.
/// ⚠ The handler is in place when this returns: a key pressed during the
/// first turn must not find the default one.
#[cfg(unix)]
fn interrupts(
    chat: std::sync::mpsc::Sender<Event>,
    editor_active: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> anyhow::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut pressed = signal(SignalKind::interrupt())?;
    tokio::spawn(async move {
        while pressed.recv().await.is_some() {
            if !editor_active.load(std::sync::atomic::Ordering::Acquire)
                && chat.send(Event::Interrupt).is_err()
            {
                return;
            }
        }
    });
    Ok(())
}

#[cfg(not(unix))]
fn interrupts(
    chat: std::sync::mpsc::Sender<Event>,
    _editor_active: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> anyhow::Result<()> {
    tokio::spawn(async move {
        while tokio::signal::ctrl_c().await.is_ok() {
            if chat.send(Event::Interrupt).is_err() {
                return;
            }
        }
    });
    Ok(())
}

/// Where `agent` looks: the absolute directories of `PATH`, so a checkout
/// the CLI runs in cannot plant an agent, and the folder `agent install`
/// puts agents in.
fn agent_roots(telmoni_dir: &std::path::Path) -> Roots {
    Roots {
        path: std::env::var_os("PATH").map_or_default(|path| {
            std::env::split_paths(&path)
                .filter(|dir| dir.is_absolute())
                .collect()
        }),
        installed: Some(telmoni_dir.join(AGENTS)),
        registry: telmoni::agents::install::REGISTRY.to_owned(),
    }
}

/// At a terminal, offers to open the sign-in page at `address`: Enter does,
/// and ignoring the offer costs nothing. A detached thread waits for the key,
/// so polling goes on and the process can end without it. With no terminal,
/// in a script, a pipe or CI, nothing is offered.
fn offer_browser(address: &str, at_terminal: bool) {
    if !at_terminal {
        return;
    }
    eprintln!("Press Enter to open it in your browser, or open it yourself.");
    let address = address.to_owned();
    std::thread::spawn(move || {
        let mut line = String::new();
        if std::io::stdin()
            .read_line(&mut line)
            .is_ok_and(|read| read > 0)
            && let Err(err) = open::that_detached(&address)
        {
            eprintln!("note: no browser could be opened ({err}); open the address yourself");
        }
    });
}

/// A non-blank variable from the environment, else from `.env` in a debug build.
fn env_var(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| dotenv_var(key))
}

/// Unquotes a single or double-quoted value and strips surrounding whitespace.
#[cfg(debug_assertions)]
fn unquote(value: &str) -> &str {
    let trimmed = value.trim();
    trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed)
        .trim()
}

/// Parses a single `.env` line looking for `target_key`.
#[cfg(debug_assertions)]
fn parse_dotenv_line(line: &str, target_key: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let (key, value) = trimmed.split_once('=')?;
    if key.trim() != target_key {
        return None;
    }
    let unquoted = unquote(value);
    if unquoted.is_empty() {
        None
    } else {
        Some(unquoted.to_string())
    }
}

/// `.env` in the working directory serves `cargo run` from the repository
/// root and is compiled out of release builds: a released binary run inside
/// someone else's checkout would otherwise take that checkout's endpoint
/// without a word.
#[cfg(debug_assertions)]
fn dotenv_var(key: &str) -> Option<String> {
    let content = std::fs::read_to_string(".env").ok()?;
    content
        .lines()
        .find_map(|line| parse_dotenv_line(line, key))
}

#[cfg(not(debug_assertions))]
fn dotenv_var(_key: &str) -> Option<String> {
    None
}
