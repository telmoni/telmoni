# Contributing to Telmoni

You need Rust, which `rust-toolchain.toml` pins for you, and Git. You don't need a coding agent, an account or a server: the tests bring their own stand-ins.

```sh
cargo build --locked --bin telmoni
cargo test --locked --test chat danger    # a few tests while you work
cargo xtask check                         # everything, before you send a change
```

## Where things are

| To change | Look in |
| --- | --- |
| The interactive screen | `src/tui.rs` and `src/tui/` |
| Which commands count as destructive | `src/danger.rs`, and `src/danger/shell.rs` for how a command line is read |
| What happens in a chat: turns, hand-offs, reviews, undo | `src/chat.rs` and `src/chat/` |
| The line-by-line chat | `src/chat/output.rs` |
| How Telmoni talks to agents (ACP) | `src/acp/`, with each protocol version in `v1` and `v2` |
| Finding and installing agents | `src/agents.rs` and `src/agents/` |
| Snapshots of files | `src/snapshots.rs` and `src/snapshots/` |
| Starting agents, and ending all they started | `src/keeper.rs` |
| Cleaning, folding and measuring text | `src/text.rs` |
| Commands and their options | `src/main.rs` and `src/commands/` |
| Settings | `src/settings.rs` |
| Signing in, and requests to a server | `src/server/` |

Each file begins with what it is for.

On the screen:

| To change | Look in `src/tui/` |
| --- | --- |
| Messages, tool calls and scrolling | `transcript.rs` |
| The message box | `input.rs` |
| Approvals and other questions | `question.rs` |
| The header, the agents and the bottom row | `bars.rs` |
| Colours and rows | `look.rs` |
| Which keys a terminal sends | `keys.rs` |
| Drawing, resizing and restoring the terminal | `terminal.rs` |

## A first change

Teaching Telmoni another destructive command is a good one. Add it to `PROGRAMS` in `src/danger.rs`, and a line with it to a test at the end of that file. Then run:

```sh
cargo test --locked --lib danger
```

## Tests

| Tests | What they do |
| --- | --- |
| `cargo test --locked --lib` | Unit tests, each in the file it tests |
| `cargo test --locked --test chat` | Hold chats through the library with scripted agents |
| `cargo test --locked --test program` | Run the built program, also in a terminal |
| `cargo test --locked --test cli` | Run the server commands against a stand-in server |
| `cargo test --locked --test replay` | Hold recorded conversations again |

A scripted agent is a list of steps: what it expects to be sent, and what it answers.

```rust
let mut steps = opening();
steps.extend([
    expect(r#""text":"hello""#),
    chunk("hi there"),
    done(3, "end_turn"),
]);
```

The steps are in `tests/support/mod.rs`. Please don't test with a real agent: it may use your own account.

The screen sends only the rows that changed, so a test can't count on which text comes first. Wait for all of it with `drawn_until` in `tests/program.rs`.

## Send a change

- Add a test that fails without your change.
- Update `README.md` if people would notice it.
- Run `cargo xtask check`.
- Say why in the commit, and [sign off](https://developercertificate.org/) with `git commit -s`.
- Ask before you add a dependency. Telmoni has few on purpose, and uses no `unsafe`.

## Test against a server

To test the built binary against a local checkout of the server beside this one, run these commands from this repository with the server's development prerequisites installed.

```sh
cargo build --locked --bin telmoni
(cd ../telmoni-server && cargo xtask check-cli ../telmoni/target/debug/telmoni)
```

## Record a conversation

`tests/recordings` has conversations between a chat and an agent, as they passed over ACP. `cargo test --test replay` holds each one again and compares what Telmoni sends, reports and draws. To record one, put the recorder between Telmoni and the agent:

```sh
cargo build --locked --workspace
export TELMONI_CONFIG_DIR=/tmp/telmoni-recording
target/debug/telmoni agent add recorded --command "$PWD/target/debug/xtask" -- record /tmp/recordings /path/to/agent ARGS
target/debug/telmoni chat --agent recorded
```

Each start of the agent writes a new file to `/tmp/recordings`, with your folder as `/project` and your home folder as `/home/you`. A recording holds everything that was said, and may name your account. Read it through and take out what is private. Then save it as `tests/recordings/NAME.v1.acp`, or `.v2.acp`, and run the test: it writes what it got to `target/tmp` for you to check and keep beside the recording. Where a conversation is there in both versions, both have to come to the same.

## Release

To release, set `version` in `Cargo.toml`, run `cargo check` to update `Cargo.lock`, and merge both to `main`. Then run the [Release workflow](.github/workflows/release.yml) manually on `main` and type that version. It runs the checks and publishes to crates.io, where a version can be yanked but never replaced. Nothing else publishes.
