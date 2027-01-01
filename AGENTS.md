# Telmoni

`telmoni` is the Rust package and CLI. Local coding agents share one terminal chat over the Agent Client Protocol (ACP). Chat needs no Telmoni server or account. Telmoni runs no models itself.

The CLI also manages sign-in, workspaces and API keys through the separate `telmoni-server` program. Only server integration work needs a sibling checkout.

## Working rules

- Before a review or fix, state its scope and stopping point. Report unrelated findings separately. Keep changes in the files that own the behavior.
- Change files only in this repository unless the user authorizes work elsewhere for this task. This includes subagents. Only one agent edits at a time. Run one Cargo command at a time.
- Ask before changing dependencies or lockfiles, acting outside this machine, running browser suites or resetting or wiping databases. Never read, print or recreate `.env`.
- Keep scratch work in `/tmp/telmoni/`. For direct CLI runs, including `cargo run`, set `TELMONI_CONFIG_DIR` to an absolute directory there dedicated to this task. The test harnesses isolate their own settings.
- **Ask before starting a real agent beyond `telmoni agent list`.** Agents can find the user's own sign-in even with an empty home. Messages can consume the user's plan. Use scripted agents from `tests/support`.
- Never use `unsafe` or weaken a test. Keep secrets and personal data out of logs and fixtures.
- Changes to this file require approval of the exact diff. When the user corrects you, append one line under Lessons and tell them. That is the only exception. This applies to subagents and hooks too.

## Commands and tests

- Run focused tests first, then `cargo xtask check` for formatting, Clippy with `-D warnings`, workspace tests and cargo-deny. Report what ran and quote failures verbatim, redacting secrets and personal data.
- The local gate skips cargo-deny if missing. CI installs it and runs actionlint separately.
- Use `cargo test --locked --test chat <name>` for scripted chats. Substitute `program` for the built CLI, `cli` for server commands against a stand-in, or `replay` for recorded ACP conversations.
- Use `cargo test --locked --lib <name>` or `cargo test --locked --bin telmoni <name>` for unit tests.
- Build with `cargo build --locked --bin telmoni`. Install with `cargo install --path . --locked`.

## Architecture

- `src/lib.rs` exposes the chat library. Keep CLI parsing in `src/main.rs`, command handlers in `src/commands`, configuration in `src/settings.rs` and server access in `src/server`.
- Keep discovery and installation under `telmoni agent`. `src/agents.rs` and `src/agents/` use the ACP Registry as the only catalog for installs.
- Keep the interactive screen in `src/tui`, with its terminal access in `terminal.rs` and `keys.rs`. Keep permission logic in `src/chat`.
- `resources/acp-path.json` supplies aliases for discovery and chat even after a registry refresh. Its bundled commands are the fallback when the cache is unavailable.
- `src/keeper.rs` handles agent process cleanup. Linux can also track descendants that leave the process group. Keep platform-specific behavior explicit.
- Reuse `private_dir` for settings, credentials, chats and snapshots. Keep snapshot exclusions in `PASSED_OVER` in `src/snapshots/git.rs` so Git and path checks agree.
- Use published dependencies and reuse shared code. Keep comments short and explain why. Update `README.md` when user-facing behavior changes.

## Agent Client Protocol

- Every agent, including one backed by an API key, joins through ACP. Keep provider names, discovery, installation and billing out of `src/chat`.
- ACP v1 is the default. In auto mode, set `TELMONI_ACP_V2=1` to offer preview v2. Any nonempty value except `0` works. `telmoni agent protocol <id> v1` or `v2` pins that agent regardless of the environment. Use `auto` to remove the pin.
- Keep version-specific behavior in `src/acp/v1` and `src/acp/v2`. Both listing and chat negotiate each connection in `src/acp/shared/version.rs`. Chat uses shared events, `Session` and `Protocol` without comparing versions.
- Support only these optional extensions. Under `src/acp/shared`, `event.rs` reads `_claude/rateLimit`, `updates.rs` reads `token_usage`, and `call.rs` reads `terminal_output_delta` and `terminal_output` under `_meta`. Legacy v1 final `usage` is read in `src/chat/turn.rs`.

## Chat and hand-offs

- Send each agent only what its session missed. Preview other agents' work before sharing it, including after a failed turn or reopen. Send exactly what the user approved, including any edits.
- Apply exclusions to the prompt itself, derived notes, previews, summaries and saved copies. Check again on retry, plan-limit transfer and restart. Handle copies left by unavailable agents.
- Preserve attribution, pins, corrections and reasons when shortening history. A superseded decision must never silently become current again.
- Link tasks, questions and completed work to their sources. Show the effect of full or partial undo and redo while preserving the original attribution.
- Read records through `record_rows` in `src/chat/record.rs`. A row ends at its newline. Keep older chats readable.
- Preserve historical fixtures in `tests/records`. Generate new examples with the built CLI and scripted agents. Test reopening them in `tests/program.rs`. ACP exchanges for replay live in `tests/recordings`.

## Writers, reviews and permissions

- Allow one writer across overlapping folders. Account for background work before switching writers, starting a review or undoing changes.
- Only the provider can enforce read-only access for the agent, its commands and child processes. A mode name alone guarantees nothing.
- For `/reviewer`, confirm the exact configured mode ID is available and active before sending, including on retry or reopen. If unconfirmed, explain why and send nothing.
- Decline permission requests during review. Request cancellation if the provider leaves the mode. Ending a review must never grant permissions.
- Warn about unexpected review changes or unavailable snapshots. Keep changes of unknown origin out of the reviewer's undo history.
- Tie replies to the source, request ID and revision shown. Recheck changed questions. Show the agent, working folder and exact destructive operation. Require `yes` in full and prefer one-time approval.
- Flag destructive operations reported without matching approval. A different folder, target or additional execution needs its own approval. Match an ACP v2 approval without a call ID once within its session and turn.

## Terminal and output

- Keep line-by-line chat and `--screen` consistent on messages, tool calls, approvals and outcomes. Share the same permission logic.
- Send command results to stdout and prompts and errors to stderr. The interactive screen draws its entire frame on stderr.
- `api-key create` writes only the secret to stdout, once. Send the key ID and notice to stderr.
- Use `text::printable` for external text and `text::exact` for approval details. Keep agent text visibly separate from Telmoni's questions.
- Keep raw JSON-RPC `error.message` and `error.data` out of `agent list --json`. Use `refused` and `probe_problem` in `src/acp/shared/message.rs`. The listing still contains launch settings and agent metadata.

## Server integration

- Use only the public `/v1` API. Consult `../telmoni-server/crates/api/src/v1.rs` for routes. Report missing routes and downstream effects. Database work belongs to the server.
- Authenticate with browser PKCE or device flow. `--device` forces device flow, which is also the fallback when a local callback is unavailable. Never authenticate the CLI with passwords or API keys.
- Authenticated commands act as the signed-in user. The server decides permissions. Never check roles locally.
- Send `User-Agent: telmoni-cli/<version> (<os>; <arch>)` using Rust's OS and architecture names.
- Preserve the output, configuration and signed-out exit code 4 tested by `every_command` in `../telmoni-server/crates/router-tests/src/cli.rs` for `login [HOST]`, `whoami`, `workspace`, `api-key` and `logout`.
- Integration checks start local services and use test databases. Read the target repository's instructions. Check only whether its `.env` exists and ask before starting if missing, since startup can create it.
- For an authorized check, build the CLI here first. From `../telmoni-server` or `../telmoni-cloud`, run `cargo xtask check-cli ../telmoni/target/debug/telmoni`.

## Git and releases

- Commit only when asked. Use `git commit -s` as the developer. Use a Conventional Commits subject and up to three lines explaining why. Omit file lists, test output, agent attribution and extra trailers.
- No branches, worktrees, pushes or pull requests. Only the developer starts the Release workflow. Never run it or `cargo publish`.

## Lessons

- Apply `text::printable` once before interpreting an input as either an ID or a displayed name. A stray character once made a workspace ID match a name instead.
- Test terminal interrupts under Dash. If the shell must check terminal restoration after Ctrl-C, catch the signal in the wrapper while preserving delivery to the CLI and its exit status.
- When only `AGENTS.md` changes, review the text and run `git diff --check -- AGENTS.md`. Skip `cargo xtask check`.
