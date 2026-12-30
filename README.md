# Telmoni

`telmoni` is one chat in your terminal shared by the coding agents on your computer: Claude Code, Codex, Antigravity and others that speak the [Agent Client Protocol](https://agentclientprotocol.com). Start a task with one agent and hand it to another, which is told what was said and which files changed. You can see what each turn changed, and undo it.

The chat needs no server and no Telmoni account. Each agent uses its own sign-in, and Telmoni runs no model itself. The same program also [operates a Telmoni server](#operate-a-server).

## Install

You'll need [Rust](https://rustup.rs) 1.100 or later, a C compiler and a linker.

```sh
cargo install telmoni --locked
telmoni --help
```

From a checkout of this repository, run `cargo install --path . --locked` instead.

## Find and install agents

Browse the [ACP Registry](https://agentclientprotocol.com/get-started/registry) and install the agents you want by ID. Telmoni reads the current registry for each new install. A new entry with a supported distribution is available without a Telmoni update. Installing an agent adds it to your list.

```sh
telmoni agent registry
telmoni agent install claude-acp
telmoni agent install codex-acp
telmoni agent install antigravity-acp
telmoni agent list                  # sign-in, models and modes
```

Telmoni shows the version, source, license and launch settings. Type `yes` to download that agent. A blank answer or closed input cancels. Telmoni checks each binary's SHA-256 before unpacking it with `bsdtar`, or with `tar` or `unzip` if you don't have that. For packages, it uses the listed version with npm (install scripts disabled) or uv (wheels only). The registry listing shows which tool each agent needs. To install a version again, delete its folder first: Telmoni tells you where that is.

The listing also names the agents Telmoni doesn't install on your computer, and why: an agent may have no build for your platform, or no checksum to check one by. Install one of those yourself, then [add it](#use-an-existing-install).

### Use an existing install

```sh
telmoni agent scan
telmoni agent add codex-acp         # use a copy already on this computer
```

The scan works offline and starts no agents. It checks Telmoni's installs, executables on PATH and ACP editors that store agents in `external_agents/registry` under their application data folder.

Run `telmoni agent registry` to refresh which commands the scan recognizes. Installing a new agent also refreshes this list. Until the first refresh, Telmoni uses a bundled snapshot of portable commands. It also recognizes `agy acp` and `gemini --acp` as local alternatives to the published commands.

For PATH discovery, Telmoni matches an executable by its filename or the short package name. A name match alone cannot confirm ACP support. `telmoni agent list` starts the agents you added and asks what they support.

Telmoni uses ACP v1. ACP v2 is in preview, so it's off unless you set `TELMONI_ACP_V2=1`. Telmoni then [offers v2](https://agentclientprotocol.com/protocol/v2/initialization#version-negotiation) to each agent separately, when listing it or opening a chat, and accepts v1 on the same connection. If an older agent rejects the v2 parameters with `Invalid params` (`-32602`), or only repeats the version back, Telmoni retries initialization once with v1.

`telmoni agent list` shows the prompt inputs and session operations each agent supports over ACP. The check opens no sessions and sends no prompts. These are the agent's capabilities. Telmoni currently sends text and restores a chat by catching the agent up in a new session.

Some agents only offer models and modes once a chat starts. If the list can't show a choice, it explains why. Use `/model` and `/mode` in the chat to see the current choices.

In `telmoni agent list --json`, `protocolVersion` is the agreed ACP version and `version` is the agent's release. The `capabilities` object includes session operations, prompt inputs, MCP transports, sign-in checks (`authStatus`) and the ability to list choices before a chat (`sessionOptions`). It is `null` if the agent couldn't be checked. A missing session capability on v2 prevents chat and is explained in `problem`. The separate `signInProblem`, `modelsProblem` and `modesProblem` fields explain gaps in the listing.

When `capabilities` is `null`, all three check problems are `null` too. Check `found` to see whether the agent is still on this computer and `problem` to see why Telmoni couldn't ask it. A timeout on an optional check leaves the agent's version and capabilities available.

JSON omits the agent's error messages and data because they can identify your account. For a refused `initialize`, `problem` gives the method and JSON-RPC code when available, or says the agent is signed out. The terminal listing and chat show the agent's own explanation.

Agents using v1 and v2 can share a chat. If a v2 agent starts another agent, you see that agent's commands and file changes too, and a permission question says which agent is asking. Telmoni can't yet change a message it has already shown. Work an agent does after its turn has ended isn't saved with that turn, and any permission it asks for then is refused.

You can add any other ACP agent by its absolute path and the arguments it needs.

```sh
telmoni agent add my-agent --command /usr/local/bin/my-agent -- acp
```

A custom command takes priority, followed by Telmoni's registry install, PATH and ACP editors. If the command you named is gone, its ID doesn't start another program: remove it first. `telmoni agent remove ID` takes the agent off your list and leaves its files in place. You can add it again offline.

Sign in with each agent's own program: `telmoni agent list` shows where that is. For an agent that is signed out, or doesn't say, the list also shows each way to sign in that the agent describes. The JSON field `signInWith` contains that guidance as display text or `null`. `/model` shows it for an agent that says it is signed out. Telmoni never runs the text.

## Chat

```sh
cd my-project
telmoni chat                        # starts with the first agent you added
telmoni chat --agent codex-acp      # or with another
```

Type a message and press Enter. The agents work in the folder you started in. A line typed during a turn waits until the turn ends. A line longer than your terminal takes (4,095 bytes on Linux) isn't sent, because its end is lost. Put long text in a file and ask the agent to read it.

You see what the agent says, each command with the first 40 lines it printed, and each change to a file. What an agent only reads isn't shown.

In the Rust library, `chat::run_with_events` reports the same eight kinds of `acp::AgentEvent` for ACP v1 and v2. These cover answer text, thinking, tool calls, reported file changes, plans, permission requests, usage and the end of a turn. Thinking and plans stay out of the line-by-line chat, its saved answers and handoffs.

When an agent asks for permission, you see everything it told Telmoni it would do: the whole command, or each file and the change to it, whether that replaces a file you have, and the tool it would use. Type the number of your answer. If the agent changes what it is asking for before you answer, you're asked again. If it stops waiting for an answer, yours isn't sent to anyone. While a question waits, whatever else arrives is held back and shown after your answer.

Telmoni's questions and notes are bold, and so is the line that names a command or tool. What an agent writes never is, so it can't pass for those. With `NO_COLOR` set, nothing is bold. A row that ends in `\` goes on in the next one.

| In the chat | What it does |
| --- | --- |
| `/model`, `/model 3` | List every agent's models, or pick one. |
| `/mode`, `/mode 2` | List the working agent's modes, or pick one. |
| `/codex MESSAGE` | Send a message to another agent, which works from then on. |
| `/brief codex` | Show what that agent would be sent to catch up. |
| `/changes`, `/changes FILE` | Show what the last turn changed, or how one file changed. |
| `/undo`, `/undo all` | Put back the files the last turn's agent reported changing, or every file that changed during it. Asks first. |
| `/redo` | Take back the last `/undo`, unless a later turn has changed files. Asks first. |
| `/handoff`, `/retry` | Show the last hand-over, or offer one that was interrupted. |
| `/usage` | Show the tokens each agent said it used, and how much of its plan's limit. |
| `/help` | List every command. |
| `/quit`, `/exit` | End the chat. Type it again if an agent doesn't stop. |
| Ctrl-C | Stop the turn. Press it again to end the chat. |

If you add text to a chat command that takes no arguments, Telmoni shows how to use it and sends nothing. For example, `/help topic` stays in the chat. To send an agent its own command of the same name, address it explicitly with `/claude /help topic`.

When the chat ends, everything its agents started ends too, even if the chat was killed. Programs that detached themselves from their agent are only found on Linux.

### Hand work to another agent

```text
/codex Review the change to the parser.
```

Name an agent by its ID without `-acp`, or one of its models by the model's name or ID: `/codex/6-luna`. If the agent that's working has its own command with that name, `/claude /codex` sends it. An agent's own command goes alone, and what the agent missed goes with your next message. The first time an agent joins, you see what it would be sent to catch up, and nothing goes until you say yes. That is the task, what was said since, the files that changed, which of those you put back, and where the chat's record is. Agents' answers are quoted in it, so none can pass for your words. Telmoni names none of the [files it never copies](#see-and-undo-changes) there, though an agent's answer might. After that, each agent is sent what it missed along with your message.

`/handoff` shows the last hand-over and whether it was received. If the chat was cut short before the agent answered, `/retry` shows you the message again and sends it once you say yes.

An agent can lose its session, for example when a program it runs on crashes. Telmoni then opens another one with it, on the model and mode it starts with, and says so. Send your message again: you see what the agent would be sent to catch up first.

### See and undo changes

`telmoni` takes a snapshot of the folder's files before and after each turn: those Git tracks, and new ones it doesn't ignore. Snapshots are kept with the chat, and your repository's index, branches and commits stay as they are.

`/undo` puts back the files that changed as the last turn's agent reported. Run it again to go back one more turn. Files can change in other ways during a turn: a command the agent ran may have written them, or you, or another chat. `/undo` names those and leaves them alone, and `/undo all` asks about them as well.

A file you've changed since the turn stays as it is, even if you save it while the others are being put back. So does a file with a second name (a hard link), anything in a Git repository inside the folder, and a file older than the turn that a command moved in, even over another. A file or folder only you could open comes back that way. A change of permissions isn't shown, except whether a file can be run. Where Git began or stopped ignoring a file during the turn, `/changes` says that nothing tells whether it changed. If an undo is cut short, reopen the chat: it tidies up and says which files went back.

This needs a folder in a Git working tree, Git at `/usr/bin/git` and at most 256 MiB of files. Files Git ignores, `.env*`, `credentials.json` and `.credentials.json` are never copied, so they can't be shown or put back. Telmoni fetches nothing from your remote. If a partial clone lacks a `.gitignore` that it needs, it says so and takes no snapshots until `git status` has fetched the file.

### Come back to a chat

```sh
telmoni resume                      # the chats held in this folder
telmoni resume 1798517300-835963    # reopen one, with --agent to choose who works
telmoni forget 1798517300-835963    # delete its record and snapshots
```

Reopen a chat from the folder it started in. Its last messages are shown, and you can still undo its turns. The agent starts afresh, with the model and mode it starts with, so your next message shows you what it would be sent to catch up. A turn that was running when you ended the chat or closed its terminal is kept as far as it went.

`forget` doesn't touch the sessions each agent keeps itself. It keeps a chat that may hold the only copy of what was in one of your files: after an undo or redo that didn't put every file back, even if you have reopened the chat since, or when the chat's record is damaged or can't be read. It then says why, and how to delete the chat all the same.

## Operate a server

These commands use a server's public `/v1` API and act as the person who signed in. The server decides what that person can do.

### Sign in

```sh
telmoni login                       # cloud.telmoni.com
telmoni login telmoni.example.com   # your own server
telmoni login --device              # approve on another computer
```

Your browser opens. If it doesn’t, open the printed address on this computer. Sign in, check the account and client, then choose **Sign in this device**. The browser hands the result back to the CLI at a temporary address on this computer. Over SSH, without a desktop, when no local port is available or with `--device`, you get an address and a code to enter in a browser anywhere. The session lasts up to 90 days, and `telmoni logout` ends it. You can also sign out the device in **Settings → Privacy**.

A server needs HTTPS, except on this computer (`telmoni login localhost:3000`). The operating system's certificates are trusted, so a private authority works once it is installed there.

You can stay signed in to several servers. Commands use the one you signed in to last. Name another with `--host telmoni.example.com` or `TELMONI_HOST`.

### Commands

| Command | What it does |
| --- | --- |
| `login [HOST]` / `logout [HOST]` | Start or end a session. `login --device` shows a code to enter in a browser. |
| `whoami` | Show who is signed in, and where. |
| `workspace list` | List your workspaces, the selected one starred. |
| `workspace new NAME` | Create a workspace and select it. |
| `workspace select NAME\|ID` | Choose the workspace other commands act on. Until you do, it's your default one. |
| `workspace show` | Show the selected workspace. |
| `workspace delete NAME\|ID` | Delete a workspace you own and everything in it. You type its name to confirm, or pass `--force`. Select another one first. |
| `api-key list` / `api-key revoke ID` | List or revoke the selected workspace's keys. |
| `api-key create` | Issue a key. Only its secret goes to stdout, and only this once. |

Use the ID from `workspace list` when two workspaces share a name, when their names look the same in that list, or when the name itself looks like a UUID. The CLI always treats a UUID as an ID, even if the workspace is gone.

Signing in again as the same person keeps your selection on that server. Switching accounts starts at the new account's default workspace. Older saved sessions still work. The first fresh login for a session saved without an account ID also starts at the default. Check `workspace show` before issuing keys.

Manage members, invitations, devices, the audit log and your account in the browser.

### Connect an application

An owner or admin can issue an API key for the selected workspace. Save the secret directly to a private location. Your application can use it as a bearer token for `GET /v1/workspaces/{workspace}` to read that workspace's ID and name. The CLI itself uses the session from `telmoni login`.

If the CLI loses the issuance response or cannot write the secret, it tries to revoke the key. If it cannot confirm revocation, it prints the key ID. Check `telmoni api-key list` in that workspace and revoke the ID if present before issuing a replacement.

## In scripts

Results go to stdout. Prompts and errors go to stderr. The exit code is 0 on success, 2 for a mistyped command, 4 when signed out of a server or the session has ended, and 1 for anything else.

`telmoni chat` also takes its messages from a pipe, one a line. The line after a question is its answer, so a message that hands work over is followed by `yes`. If nothing had to be asked, that `yes` isn't sent to the agent. A permission is answered only by a line that comes after the agent asks for it. If a line can't reach the agent or model it names, the lines after it aren't sent to the agent that stayed. Telmoni says so and drops them until one names an agent. When the input ends, the turn in hand finishes, and anything an agent still asks permission for is refused. At a terminal, a chat needs its errors shown there or in one pipe with the results, since that's where it asks you. `telmoni agent list --json` is for programs to read.

## What it keeps

Everything is in `~/.config/telmoni` (`$XDG_CONFIG_HOME/telmoni`, or `%APPDATA%\telmoni` on Windows). `TELMONI_CONFIG_DIR` keeps it elsewhere, and must be an absolute path for agents and chats.

| File | What it holds |
| --- | --- |
| `config.json` | The agents you added. |
| `agents/` | Registry installations, their launch settings and the offline PATH cache for each platform. |
| `chats/` | Each chat's messages and snapshots, readable only by you. |
| `credentials.json` | Your sessions on servers, readable only by you. |

## Contributing

To test the built binary against a local checkout of the server beside this one, run these commands from this repository with the server's development prerequisites installed.

```sh
cargo build --locked --bin telmoni
(cd ../telmoni-server && cargo xtask check-cli ../telmoni/target/debug/telmoni)
```

To release, set `version` in `Cargo.toml`, run `cargo check` to update `Cargo.lock`, and merge both to `main`. Then run the [Release workflow](.github/workflows/release.yml) manually on `main` and type that version. It runs the checks and publishes to crates.io, where a version can be yanked but never replaced. Nothing else publishes.

Run `cargo xtask check` and [sign off](https://developercertificate.org/) with `git commit -s`. Contributions use the project's [Apache 2.0 license](LICENSE) unless you specify otherwise.

[Code of conduct](https://github.com/telmoni/.github/blob/main/CODE_OF_CONDUCT.md) · [Report a vulnerability](https://github.com/telmoni/.github/blob/main/SECURITY.md)
