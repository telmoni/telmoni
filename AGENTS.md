# Telmoni CLI — Agent Guidelines

The `telmoni` command-line client ([`telmoni/telmoni`](https://github.com/telmoni/telmoni)): one Rust binary over a library the tests drive. It is a client of the platform ([`telmoni/telmoni-server`](https://github.com/telmoni/telmoni-server), checked out as `../telmoni-server`) or a deployment built on it, and of nothing else: nothing here runs on a server, holds a database or verifies a session. It calls only the deployment a login names (`login --endpoint`, `TELMONI_ENDPOINT`, the config file's `endpoint` or the saved session's; there is no default), and afterwards the endpoint its saved session was made against; no other host is called from `src/` but by `agent install`, which fetches the ACP registry and the build or npm package it names.

**A client of the platform.** The platform is accounts and their workspaces: the CLI signs a person in, lists their workspaces and keeps the one chosen. `agent`, `chat`, `resume`, `forget`, `check` and `eval` work on this machine alone, but for `agent install`, which fetches an agent from the ACP registry.

**`ARCHITECTURE.md` is how the CLI works and why:** its commands and lanes, sign-in, sign-out and a refused session, the agents and the chat, configuration, the saved login and the chats' records, exit codes, the transport and its errors. Read it before changing behaviour, and change it in the same change.

## Commands
| What | Command |
|---|---|
| One test | `cargo test --locked --test auth_tests <name>` (the library on a mock transport), `--test chat_tests <name>` (a chat through the library with a stand-in agent) or `--test cli_tests <name>` (the built binary in a home of its own) |
| After every change | `cargo xtask ci`, seconds once built, no permission needed: fmt, the toolchain against `rust-version`, clippy `-D warnings`, build, test, doc, `cargo deny --locked check` |
| By hand | `cargo run --locked -- <command>` against the platform's `cargo xtask dev` (`TELMONI_ENDPOINT=http://127.0.0.1:3000`) |
| Package a release | `cargo xtask dist`, into `dist/` (needs cargo-about) |
| Against the platform | from `../telmoni-server`, `cargo xtask check-cli <built bin>`: signs in, lists workspaces and signs out on loopback (needs its Postgres) |

- Pass `--locked` to every Cargo command that resolves dependencies: without it Cargo may rewrite `Cargo.lock`, which needs asking. `cargo xtask` adds it itself.
- Tests need nothing running: no network beyond a listener the test owns on this machine, no services, no `.env`. Reuse the suites' helpers before writing one: `MockTransport`, `log_in` and `recording` in `auth_tests.rs`, `chat` and `chat_among` in `chat_tests/main.rs` with the stand-in agent from `plant_agent` (`tests/support/mod.rs`), `Sandbox`, `plant_session` and `platform` in `cli_tests/` (the binary cannot finish a sign-in in a test).
- **A sign-in by hand replaces and ends the saved session**, and `logout` ends it on the platform. Run them only with `TELMONI_CONFIG_DIR` set to an absolute scratch path (`/tmp/telmoni/cli-config`), never against the real saved login. Approve the code at the deployment's `/device` page (on the core's dev server, as `ada@example.com`, password `password`).
- `.github/workflows/` is linted only in CI (actionlint), not by `cargo xtask ci`; every action there is pinned to a commit, its version in a comment.

## Ask First, Never
- Never read, print, diff or recreate `.env` or the real saved login (the Keychain item `telmoni` on a Mac, the credentials file): the login holds a session's token. To change one `.env` key, `cp -p .env /tmp/telmoni/`, then change that key by name.
- Ask first: a dependency change (any `Cargo.toml` or `Cargo.lock` edit, lockfile refreshes included; anything added must pass `cargo deny check`), any external-state change such as publishing a release or a package.
- This repo only: change nothing in `../telmoni-server` or any other repository unless the user says so for this task, subagents included; reading is fine.
- Commit only when asked. No branches, worktrees, pushes or pull requests. A release is the version in `Cargo.toml` bumped in one commit on `main` when the owner says; the owner then starts the release workflow by hand, which tags and publishes on their approval; never a tag or `cargo publish` by hand, and never a run started for them.
- This file changes only with the user's approval: propose the exact diff and wait for a yes. *Lessons* is the exception: add a line when the user corrects you, and say so.
- No agent signatures anywhere: no `Co-authored-by` or "Generated with" lines, agent or model names, badges or links, in commits, code, comments, tests or docs.

## How We Work
- **Pre-launch:** the release a stranger keeps is the one made on the frozen wire. Change commands, flags, the credentials file and the config file straight to their ideal shape: no migration of an old file, no deprecated aliases, no shims.
- **Build only what is asked:** the smallest change, in the files that already hold it. No feature, option, abstraction, layer, helper, crate, command, flag or file for a need not here yet, and no refactor beyond the task (a split, a rename, a rewrite for style): propose it with its cost and wait. New repositories, packages, services and workflows are the owner's.
- **Never weaken a test** or leave the tree broken.
- **Comments say why, never what:** a doc comment in a line or two, an inline one in one, a test's doc in one line on what it proves. The reasoning behind a change goes in `ARCHITECTURE.md` or the commit message, never above a function; editing a comment means shortening its whole block.
- **Scratch** scripts, backups and logs go in `/tmp/telmoni/`. Bulk edits are fine; check what they changed.
- **Keep the repo slim:** fix a real problem where it lives; no guard script, lint gate, CI job or xtask step for a problem that is not happening.

## Code Rules
- **The platform's code is the contract:** the `/cli/v1` lane in `../telmoni-server/crates/web/src/app/cli.rs` and the console's `/device` page, the service behind them in `crates/auth/src/service.rs`, and their router tests in `crates/web-tests/tests/routes.rs`. Read them before touching `src/auth/`, `src/client.rs` or `src/commands/`, and report a disagreement rather than working around it here.
- **A command that calls the platform needs its lane there first:** no client for a lane the platform does not serve; propose the lane to the owner. `agent`, `chat`, `resume`, `forget`, `check` and `eval` call no host but the ACP registry for `agent install`: they read this machine, start the agents the person chose and keep their chats, evaluations and memories here (a chat and `check` also run Git in the working directory; no agent is closed off: a reviewer or a checker is started in a copy of the files and a run's agent in a clone, each as the person runs it; the chat itself writes files there only on a yes to `/undo`, `/redo` or `/keep`).
- **An agent is spoken to through the protocol's own SDK:** `agent-client-protocol` holds each agent's connection and session (`Connection` in `src/acp.rs` and the first-version `Session` in `src/acp/v1/session.rs`; `src/acp/v2/mod.rs` for an agent that selects the protocol's second version, a preview, which is read through that version's types and handed to the chat as the first's): the SDK owns wire request IDs and JSON-RPC envelopes. The stdio transport supplies newline-delimited messages to the SDK and filters non-message output. Every request, notification and answer to an agent is built there from the SDK's types (`acp::protocol`), never from a `json!` body, and everything an agent sends is read through them and reaches the chat typed (`Incoming`), with session routing separate from the typed payload; what lies outside the protocol (a tool call's `rawInput`, a `_meta` key) is the one exception, and a type whose wire form the two versions share crosses between them by that form (`same` in `acp/v2/mod.rs`). A test's stand-in sends what the protocol requires. Only starting the agent's process is the CLI's own (`ARCHITECTURE.md`, *Decisions*). The SDK stays at one exact version: changing it or its features is a dependency change.
- **A person signs in with the device flow** (RFC 8628) and nothing else: no API key (the platform issues none), no loopback redirect, listener or PKCE. A browser opens only when a person at a terminal presses Enter.
- **Stateless machines:** the CLI runs over SSH, in containers, on CI runners and on hosts with no browser. Nothing may depend on a browser reaching the machine, a listening port, or state beyond the saved login, `config.json`, the recorded chats (`chats/`, files 0600 in a 0700 folder) and the records of evaluations and memories (`evaluations.jsonl` and `memories.jsonl`, 0600) beside it, and the agents `agent install` puts in `agents/`.
- **Never show a secret:** no session token or device code in output, logs or errors. A struct holding a secret writes its `Debug` by hand. The token comes only from sign-in, never an argument or a variable.
- **Scope:** `acp`, `login`, `logout`, `status`/`whoami`, `workspaces`, `config`, `agent scan`, `install [ID]`, `list`, `add <ID>` and `remove <ID>`, `chat`, `resume [CHAT]`, `forget <CHAT>`, `check`, `eval`, `eval list` and `eval show <EVALUATION>`; one saved login per configuration directory, and no profiles: `TELMONI_CONFIG_DIR` names another directory, never a profile.
- **Tests are hermetic:** HTTP (`Transport`), the waits between polls, the browser offer and the paths of both files, the chats and the records of evaluations and memories are injected, so tests write under `std::env::temp_dir()`; the unit tests in `acp/shared/review.rs` and `chat/snapshots/tests.rs`, and one in `chat/handover.rs`, make their folders under `/tmp`, and so does the binary on Linux wherever `cli_tests/` has it start a checker, for the copy it reads (`Review::new` in `acp/shared/review.rs`). No network but loopback listeners the tests own, no sleeps.
- **Environment only at the edge:** only `main.rs` (and clap's `env` attribute on `login --endpoint`) reads the environment and standard input, and passes values down, but for the chat's line editor (`editor.rs`), which reads the terminal itself; reqwest reads the proxy variables itself, as rustyline, clap, `open` and tokio read their own (`ARCHITECTURE.md`, *Configuration*). A `.env` is read in debug builds only, so a checkout the CLI runs in cannot redirect the endpoint.
- **Output:** stdout carries only the command's output; diagnostics go to stderr or `tracing`.

## Git
- Conventional commits (`feat:`, `fix:`, `refactor:`, `docs:`, `chore:`) of 1–5 lines: a subject, then optionally a blank line and up to three lines on *why*. No file lists, test output or trailers but the sign-off.
- `git commit -s`: signed off ([DCO](https://developercertificate.org/)) by the developer it is for, from git's `user.name` and `user.email`, never an agent.
- A merge the owner asks for is made in a clone with `git merge --no-ff --signoff`, never GitHub's merge button, whose commit carries no sign-off.

## Lessons
What a correction taught, one line each, newest last. Add to it when the user corrects you; a lesson that hardens into a rule moves up to its section.

- A small change comes back in minutes: its focused tests, then the gate once. Offer anything more (a second review, a run against a live deployment) instead of doing it.
- A change leaves docs stale far from the sections it edits (an "only `status`", an "alone", a "reads nothing else"): read `README.md`, `ARCHITECTURE.md` and the help text whole against the code, in passes, until one finds nothing material.
- An agent needs no API key: the CLI just starts it, as an ACP editor does, on the sign-in the person gave it, a subscription or a key. The docs never advise a key over a subscription.
- The docs describe the version in `Cargo.toml` as the release it will be: nothing about an earlier release, nor about this one not being out yet.
- Shortening the docs never removes what they tell an agent: a cut to `ARCHITECTURE.md` or `AGENTS.md` is proposed as an exact diff, and waits for a yes.
- Each ACP version keeps its entry point (`mod.rs`) and implementation in its own folder. Agent probes, process groups and review workspaces belong in `src/acp/shared/`.

## Definition of Done
- [ ] `cargo xtask ci` passes, or its failure is reported verbatim; the report names what was run.
- [ ] No secret, token or PII reaches output, a log or a commit.
- [ ] `ARCHITECTURE.md` still says what the code does: a change that alters a line there updates it in the same change.
- [ ] A change a user can see names the pages it leaves wrong (`README.md` here, the platform's docs in `../telmoni-server/crates/web/src/app/docs.rs` and `docs/article.rs`).
- [ ] Nothing that needs asking happened unasked (dependencies, external state, other repos, commits); anything untested is reported with the command that would test it.
