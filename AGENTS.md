# Telmoni CLI

Rust binary over a library. Read [ARCHITECTURE.md](ARCHITECTURE.md) before changing behavior. Update it in the same change.

## Boundaries

- Never read, print, diff or recreate `.env`, `.env.example` or the saved login (file or macOS Keychain). For an authorized environment edit, `cp -p .env /tmp/telmoni/` first. Change only the named key.
- Manual login and logout can revoke sessions. For manual runs set an absolute scratch `TELMONI_CONFIG_DIR` under `/tmp/telmoni/`. Keep scripts, backups and logs there.
- Ask before changing dependencies, any `Cargo.toml` or `Cargo.lock`, or external state. Other repos stay read-only for you and subagents unless authorized for this task.
- Show the exact diff and await approval before editing this file or shortening `ARCHITECTURE.md`. Preserve guidance. After a correction, append one lesson without approval and tell the user.
- Fix the requested problem where it lives. Reuse existing code. Check bulk edits. Propose extra refactors with their cost and wait. New repos, packages, services and workflows belong to the owner.

## Verify

- Cargo needs `--locked` for dependency resolution. `cargo xtask` supplies it.
- Run `cargo test --locked --test <suite> <name>`. Reuse `auth_tests` mocks, `chat_tests` stand-ins and `cli_tests` sandboxes. [Test guide](ARCHITECTURE.md#testing)
- Inject paths, HTTP, waits and browser behavior. Use temp directories and owned loopback listeners. No services, real logins or sleep-based synchronization. Never weaken tests.
- Finish with `cargo xtask ci` once per change. Report commands, verbatim failures with secrets redacted, and how to check anything untested. Offer extra reviews or live runs first.
- Local dev uses `cargo run --locked -- <command>` against `../telmoni-server` running `cargo xtask dev` at `http://127.0.0.1:3000`. [Integration check](README.md#contributing)

## Contracts

- Before editing `src/auth/`, `src/client.rs` or `src/commands/`, read `../telmoni-server/crates/` files `web/src/app/{cli.rs,_console/device.rs}`, `auth/src/service.rs` and `web-tests/tests/routes.rs`. Report mismatches. Propose missing routes first.
- Support headless use. One login per config directory, no profiles. The default endpoint comes last, after the flag, environment, config and saved login. Tokens come only from RFC 8628 sign-in. Open browsers only on Enter at a terminal. Only `agent registry` and `agent install <ID>` fetch outside the deployment. Follow [command scope](ARCHITECTURE.md#commands-and-their-lanes) and [file permissions](ARCHITECTURE.md#data).
- Agents retain user access. Reviewers and checkers get copies, runs get clones. Require approval for `/undo`, `/redo` and `/keep`.
- The pinned ACP SDK owns connections, sessions, IDs and envelopes. Use SDK types both ways. Stand-ins must follow the protocol. Keep routing separate from typed `Incoming`. Reserve raw JSON for opaque fields like `rawInput` and `_meta`. Use `same` only for identical wire formats.
- Read environment and stdin in `main.rs`. See [exceptions](ARCHITECTURE.md#configuration) for clap, terminal editing, temporary directories and libraries. Only debug builds read dotenv files.
- For [full-screen chat](ARCHITECTURE.md#full-screen-chat), keep terminal control in `src/terminal/`, drawing in `src/ui/` and approvals in `src/chat/`.
- stdout carries results. Use stderr or tracing for diagnostics. Never expose session tokens or device codes. Handwrite `Debug` for secrets. Keep real personal data out of reviews, logs and commits.
- Pre-launch, change commands, flags and file formats directly. No migrations, deprecated aliases or shims. Comments explain why in one line, two for docs. Shorten edited blocks.

## Git

- Commit only on request. Use `git commit -s` with the developer’s identity. Keep conventional commits to 1–5 lines including at most three lines of rationale. Only the sign-off trailer. No agent attribution anywhere.
- No branches, worktrees, pushes or PRs. Requested merges use `git merge --no-ff --signoff` in a clone.
- Bump versions only on request, in one commit on main. The owner starts and approves [releases](ARCHITECTURE.md#distribution). Never tag or publish manually. Pin actions by commit with version comments.

## Lessons

- Recheck the full README, architecture and help after behavior changes. Flag stale server pages in `crates/web/src/app/docs.rs` and `docs/article.rs`.
- Document the release in `Cargo.toml`. Agents reuse existing sign-ins. Never favor keys over subscriptions.
- Each ACP version owns its `mod.rs` and SDK-specific code. Keep probe orchestration, process groups and review workspaces in `src/acp/shared/`.
- Build and test on Linux. Defer macOS builds and tests until the final platform review. Never assume access to a Mac or claim unverified support.
