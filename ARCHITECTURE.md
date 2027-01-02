# Telmoni CLI architecture

The [`telmoni` binary](src/main.rs) parses commands and passes them to [command handlers](src/commands/). The [Rust library](src/lib.rs) runs a chat with local agent processes. Each agent uses its own sign-in. Chat works without a Telmoni account or server.

## From a message to a reply

1. The [chat command](src/commands/chat.rs) opens the thread in the working folder, starts the first agent and chooses the terminal interface. The [chat loop](src/chat.rs) receives user input and agent events through one channel.
2. Each [agent in the chat](src/chat/seats.rs) has its own session. When the recipient changes, the [hand-off](src/chat/handoff.rs) shows what the next agent would receive and asks for approval. The [turn](src/chat/turn.rs) sends the approved context and the user's message.
3. The [ACP client](src/acp.rs) exchanges JSON-RPC messages with the agent over standard input and output. [Negotiation](src/acp/shared/version.rs) selects [v1](src/acp/v1.rs) or [v2](src/acp/v2.rs) for each connection. Both produce [shared events](src/acp/shared/event.rs). A message, tool call or approval ID belongs to its source. Two agents can use the same ID.
4. [Replies](src/chat/replies.rs) combine chunks and account for messages the agent replaces or withdraws. The screen can show progress during a turn. When the turn ends, the chat records the agent's answer and what changed.

## What survives a restart

The [record](src/chat/record.rs) stores one JSON object per line. A row counts only once its newline has been written. The numbers in `/thread` identify messages in that history. [Notes](src/chat/notes.rs) use those numbers to trace decisions and corrections back to their sources.

The [session history](src/chat/sessions.rs) tracks what each agent has seen. When a session reopens, the [brief](src/chat/brief.rs) supplies what it missed. A fresh session needs earlier context too. [Exclusions](src/chat/thread.rs) apply to the hand-off, derived notes and the [copy of the thread](src/chat/copies.rs) that agent can read. Agents run as the user, so exclusions cannot restrict their access to files on disk.

## Who can change files

The [folder lock](src/chat/folder.rs) coordinates writers across Telmoni chats in overlapping folders. [Background work](src/chat/background.rs) can keep the folder busy after a reply. The [roster](src/chat/roster.rs) tracks the next recipient separately from the agent allowed to edit.

For a [review](src/chat/review.rs), Telmoni checks that the configured mode is active and declines permission requests. Only the agent's provider can enforce read-only access. The [permission handler](src/chat/permission.rs) matches an answer to the request the user saw. [Destructive command checks](src/danger.rs) use the [shell parser](src/danger/shell.rs) to identify what a command might overwrite or remove.

[Snapshots](src/snapshots.rs) use a separate Git store. The [file history](src/chat/files.rs) tracks the snapshots around each turn. [Undo and redo](src/chat/undo.rs) check for intervening edits before restoring files.

## Two terminal interfaces

The [line-by-line interface](src/chat/output.rs) writes results to stdout and prompts to stderr. The [interactive screen](src/tui.rs) draws on stderr. Both use the same chat loop and permission checks.

| Screen component | Responsibility |
| --- | --- |
| [Transcript](src/tui/transcript.rs) | Messages, tool calls and the reader's position as output arrives |
| [Details](src/tui/details.rs) | Selecting messages, opening tool calls and hand-offs, and choosing what to copy |
| [Reply reader](src/tui/replies.rs) | Browsing numbered replies by author and comparing two answers while keeping each reading position |
| [Keys](src/tui/keys.rs) and [input](src/tui/input.rs) | Terminal key sequences, draft text and cursor movement |
| [Questions](src/tui/question.rs) | Approval focus, request revisions and answers |
| [Bars](src/tui/bars.rs) | Header, agents, next recipient and footer |
| [Rows and colours](src/tui/look.rs) and [text](src/text.rs) | Cleaning, measuring and wrapping text, keeping agent output distinct from Telmoni's own words |
| [Terminal](src/tui/terminal.rs) | Reading keys, drawing changed rows, clipboard requests, resizing and restoring the terminal |

## Agents and server commands

The [agent commands](src/commands/agent.rs) use [discovery](src/agents.rs), the [ACP Registry](src/agents/registry.rs) and the [installer](src/agents/install.rs). [Settings](src/settings.rs) keep the user's agent definitions. A [keeper](src/keeper.rs) manages the lifetime of each agent process and its children.

The [server commands](src/commands/server.rs) handle sign-in, workspaces and API keys through the [public API client](src/server/api.rs). The server decides permissions. The [server architecture](https://github.com/telmoni/telmoni-server/blob/main/ARCHITECTURE.md) describes the other side of that API.

## Development and verification

Use the [pinned Rust toolchain](rust-toolchain.toml), Git, a C compiler and a linker. Build with `cargo build --locked --bin telmoni`. The tests supply scripted agents and a stand-in server.

| What to check | Command |
| --- | --- |
| Library units, such as the `PROGRAMS` rules in `src/danger.rs` | `cargo test --locked --lib danger` |
| Chat behaviour through the library | `cargo test --locked --test chat` |
| The built CLI, including terminal sessions | `cargo test --locked --test program` |
| Server commands against a stand-in | `cargo test --locked --test cli` |
| Recorded ACP conversations | `cargo test --locked --test replay` |

Use the [scripted agents](tests/support/mod.rs) to specify what a test agent should receive and how it should reply. In [terminal tests](tests/program.rs), wait for all expected changes with `drawn_until`. Only changed rows are drawn, so their order can vary.

Test code stays under 30% of the Rust code, not counting blank lines and comments. Add a case to an existing test before you write a new one, and check that it fails when you break what it protects. A test that only repeats a list from the code protects nothing.

The [local check](xtask/src/main.rs) runs formatting, Clippy with warnings denied, workspace tests and cargo-deny when installed. Run it with `cargo xtask check`. [CI](.github/workflows/ci.yml) installs cargo-deny and also checks the workflows.

To test the built CLI against a sibling checkout of the server, install the [server prerequisites](https://github.com/telmoni/telmoni-server#run-it-locally) first. This check starts PostgreSQL and uses a test database.

```sh
cargo build --locked --bin telmoni
(cd ../telmoni-server && cargo xtask check-cli ../telmoni/target/debug/telmoni)
```

## Record a conversation

The [recorder](xtask/src/record.rs) sits between the CLI and an ACP agent. It starts the specified program and captures both sides of the conversation. A real agent can use your account even with separate Telmoni settings.

```sh
cargo build --locked --workspace
mkdir -p /tmp/telmoni
work=$(mktemp -d /tmp/telmoni/record.XXXXXXXX)
export TELMONI_CONFIG_DIR="$work/config"
target/debug/telmoni agent add recorded --command "$PWD/target/debug/xtask" -- record "$work/recordings" /path/to/agent ARGS
target/debug/telmoni chat --agent recorded
```

Each start creates a numbered `.acp` file in `$work/recordings`. The recorder substitutes `/project` for the working folder and `/home/you` for the home directory. Review the whole file and remove private details before saving it in [tests/recordings](tests/recordings/) as `NAME.v1.acp` or `NAME.v2.acp`.

Run `cargo test --locked --test replay`. For new or changed output, the [replay test](tests/replay.rs) writes a candidate `.told` file and prints a comparison command. Review the result before keeping it beside the recording, then rerun the test. Matching v1 and v2 recordings also check that both versions give the user the same result.

## Release

Set `workspace.package.version` in [Cargo.toml](Cargo.toml), run `cargo check` to update `Cargo.lock` and merge both to `main`. A maintainer starts the [Release workflow](.github/workflows/release.yml) manually on `main` with that version. It checks the version, runs the checks, builds the package and publishes to crates.io.
