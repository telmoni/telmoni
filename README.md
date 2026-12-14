# Telmoni

Telmoni is a CLI for working with several coding agents in one conversation, in your terminal or in an editor that speaks the Agent Client Protocol (ACP). Ask one agent to fix a bug, hand the next turn to another to write a regression test, then return to the first agent’s session. Telmoni shows you the context it will pass along and keeps a local chat record you can reopen from your project folder.

Telmoni starts the agents you already use through the Agent Client Protocol (ACP). Each agent uses its own tools, its existing sign-in and its own connection to its provider.

[![CI](https://github.com/telmoni/telmoni/actions/workflows/ci.yml/badge.svg)](https://github.com/telmoni/telmoni/actions/workflows/ci.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE)

## Install

Telmoni supports x86_64 Linux. Native macOS builds and tests are deferred.

To build from this repository, install a C compiler, a linker and [rustup](https://rustup.rs). The repository selects the Rust toolchain it needs.

```sh
git clone https://github.com/telmoni/telmoni
cd telmoni
cargo install --locked --path .
```

On x86_64 Linux, the release installer downloads the binary and verifies the archive against the release checksum. Set `TELMONI_VERSION` to pin a version or `TELMONI_INSTALL_DIR` to choose the destination. [Release downloads](https://github.com/telmoni/telmoni/releases)

```sh
curl -fsSL https://github.com/telmoni/telmoni/releases/latest/download/install.sh | sh
```

You can also build the published crate with `cargo install --locked telmoni`. To verify a downloaded Linux archive’s build provenance, run `gh attestation verify telmoni-linux-x86_64.tar.gz --repo telmoni/telmoni`.

## Start your first chat

From the project folder you want the agents to work in, run `telmoni agent scan`. It finds compatible agents and adapters on your `PATH` and among those you installed with Telmoni. Add the IDs you want from its output. If several commands share an ID, the scan shows the one Telmoni will start. A valid command you supplied with `--command` takes priority, followed by the program on `PATH`, then the copy installed by Telmoni.

To get an agent's ACP adapter, run `telmoni agent registry` to list the agents in the public [ACP registry](https://agentclientprotocol.com/get-started/registry), then `telmoni agent install <ID>` to install one and add it. Telmoni downloads the agent's build and checks it against the registry's checksum, or installs its npm package with npm. Each agent goes into Telmoni's own configuration directory. For example, to install Codex and OpenCode, run these commands in your shell.

```sh
telmoni agent install codex-acp
telmoni agent install opencode
telmoni agent list
telmoni chat --agent codex-acp
```

One agent is enough to start. `telmoni` on its own opens a chat with the first agent you added. Sign in through the agent’s own program if it needs a sign-in. If the registry lists an agent as `npm`, Telmoni can install its package even when its build has no checksum. Install agents marked `no checksum` or `uvx only` yourself. For a custom adapter, use `telmoni agent add <ID> --command <ABSOLUTE_PATH> -- <ARGS>`.

In the chat, send the first message and wait for the reply. The remaining lines show how to preview a handover, change agents, and return to Codex.

```text
Fix the retry loop so a request stops after three attempts.
/brief opencode
/opencode Add a regression test for the three-attempt limit.
/codex Review the test against your fix.
```

The first time you hand the conversation to another agent, Telmoni shows the handover and asks for your approval. Returning to an agent with a live session reuses that session and catches it up on what it missed. One agent at a time takes the next turn in the working directory.

Type `/model` to see the available models or `/usage` for the token counts agents reported. Ctrl-C asks the agent to stop. For agents using ACP v2, the turn fails after ten minutes without progress or five seconds after cancellation. Waiting for your permission pauses the ten-minute timer. If a turn times out, Telmoni stops that worker. You can continue in the same chat. The next time you message that agent, Telmoni starts a fresh session and asks you to approve the catch-up from the chat record. A plain message keeps the previously reported model. If the fresh session cannot select it, the message stays unsent. Telmoni leaves the timed-out request in the record and never resends it automatically. A piped chat exits with status 1 if a turn timed out. Use `/quit` to leave the chat or `/help` for the full set of commands.

## Use several agents in one editor thread

Add your agents with the CLI as above. In an ACP v1 editor with a picker for session configuration options, add a custom agent server named **Telmoni**. Set its command to the absolute path printed by `command -v telmoni`, and its arguments to `acp`.

Open your project and start a **Telmoni** thread in the editor's agent panel. Its model picker lists models with the agent that runs them. Changing models within one agent keeps its session. Choosing another agent opens a permission card with the handover. Approve it to send that context with your next message, or decline to keep talking to the current agent. If the working agent exits or its turn times out, use the picker to restart it with a fresh handover or return to another agent in the same thread.

The editor handles tool approvals and cancellation. Open the thread with one project folder and its stdio MCP servers. Leave additional folders, a custom system prompt and initial configuration options unset. Each thread accepts text and resource links and forwards those servers. An ACP v2 agent must advertise stdio support to open a thread with those servers. After closing the thread, you can reopen its record from the terminal. The slash commands below are for terminal chats.

## Review, run and compare changes

| What you want to do | What to type in the terminal chat |
| --- | --- |
| Get a second opinion while the writer continues | `/ask opencode Does the retry limit cover timeouts?` gives the reviewer your question and a copy of the current files. |
| Have a second agent check the writer’s changes | With Codex writing, `/check opencode` gives OpenCode the conversation and the patch. If it finds a problem, Codex can fix it or explain the change. OpenCode checks that answer and you see any disagreement. |
| Give an agent a separate implementation task | `/run opencode = Add cancellation to the retry loop` starts a run in its own Git clone. |
| Compare approaches to the same task | `/eval codex,opencode = Add a retry limit` starts both from the same files and compares their changes, test results, time and reported token use. |

Telmoni runs Git as `/usr/bin/git`. Reviewers and checkers work in copies of your files and currently require Linux and a Git working tree. Runs and evaluations require a recorded chat in a Git working tree and can run up to three agents or models at once. You see what each task will send before it starts. Agents and project tests run with your normal access to files and the network.

Use `/board` to see who is working or waiting for permission. `/runs` lists the run numbers. If a run times out, its worker stops and its clone stays available for inspection. For run 2, `/diff 2` lists the changed files and `/diff 2 <file>` shows a patch. Use `/keep 2` to preview and approve a merge into your working files, or `/discard 2` to delete its clone after confirmation. Keeping changes requires Git 2.38 or later.

To test each run automatically, set the project’s test command in `.telmoni/settings.json`, for example `{"test": "cargo test"}` in a Rust project. The command is one line: join steps with `&&` or put them in a script. Evaluations also test the starting files so you can compare each result with the baseline.

Two workflows also start from the shell. Both ask for approval at an interactive terminal.

```sh
telmoni check --with opencode
telmoni eval "Add a retry limit" --models codex,opencode
```

`telmoni check` reviews the current uncommitted changes. It exits 0 for a clean review or an empty change, 3 for findings and 5 for a declined or incomplete review. Setup errors such as a missing agent exit 1. Invalid command syntax exits 2. Use `telmoni eval list` and `telmoni eval show <EVALUATION>` to revisit comparisons for this folder.

## Pick up where you left off

- **Reopen a conversation.** Run `telmoni resume` in the original project folder to list its chats, then `telmoni resume <CHAT>` to continue one. If a handover was interrupted, `/handoff` shows what was recorded. When delivery is uncertain, `/retry` previews the saved prompt and asks before resending it.
- **Inspect or undo a turn.** In a Git working tree, Telmoni snapshots the files in the chat folder around each turn. `/changes` shows what the last turn that changed files did, and `/changes <file>` shows the diff. `/undo` previews the files it would restore, including later edits that would be lost, and asks for approval. `/redo` reapplies an undone turn. [Snapshot coverage and limits](ARCHITECTURE.md#snapshots-of-the-working-files)
- **Remember project conventions.** For example, `/remember Run make check before submitting a change` saves a fact for this folder. New agent sessions receive its saved memories with their first prompt. Use `/memory` to see what was shared and `/memory retire <number>` to retire a fact.
- **Delete a chat.** Chat records, snapshots and run clones live in Telmoni’s private configuration directory. Once a chat is closed, `telmoni forget <CHAT>` deletes those records for that chat. Folder memories and evaluation results are kept separately.

## Optional workspaces

If your team runs a Telmoni server, you can also use the CLI to see and select a workspace. Replace the example URL with your deployment’s base URL, or leave `--endpoint` out to sign in at the default deployment. Open the address printed by `login` in a browser and confirm the code. The browser can be on another machine.

```sh
telmoni login --endpoint https://telmoni.example.com
telmoni workspaces
telmoni status
```

Use `telmoni config set workspace <ID>` to select a workspace from the list and `telmoni logout` to end the session. Terminal chats, editor threads, reviews and evaluations work without a Telmoni account. [Sign-in and configuration](ARCHITECTURE.md#signing-in)

## Contributing

Telmoni is a Rust binary over a library. For the command behavior, local file formats and design decisions, read the [architecture guide](ARCHITECTURE.md).

Install the dependency checker with `cargo install cargo-deny --version 0.19.4 --locked`, then run `cargo xtask ci`. Linux CI also exercises sign-in and workspaces against the server. With both repositories checked out side by side, run `cargo xtask check-cli ../telmoni/target/release/telmoni` from `../telmoni-server` after the CLI gate. That check uses Docker and an isolated test login.

[Contributing and AI policy](https://github.com/telmoni/.github/blob/main/CONTRIBUTING.md) · [Code of Conduct](https://github.com/telmoni/.github/blob/main/CODE_OF_CONDUCT.md) · [Report a vulnerability](https://github.com/telmoni/.github/blob/main/SECURITY.md)

## License

Telmoni is licensed under Apache-2.0. Contributions are licensed on the same terms unless you specify otherwise. [License](LICENSE) · [Notice](NOTICE)
