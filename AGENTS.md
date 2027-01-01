# Telmoni

`telmoni` is a Rust CLI. Local coding agents share one terminal chat over the Agent Client Protocol (ACP). It runs no models, and chat needs no server or account.

[ARCHITECTURE.md](ARCHITECTURE.md) shows where things are and how to test them. Each file begins with what it is for. Read that before you change it.

## Ask first

- Starting a real agent, beyond `telmoni agent list`. It can use the user's own sign-in and plan. Use the scripted agents in `tests/support`.
- Changing dependencies, lockfiles or this file. Show the exact diff for this file.
- Changing anything outside this repository or this machine, and wiping databases.
- Committing. Never push, branch, release or run `cargo publish`.

Never read or print `.env` or credentials, use `unsafe`, or weaken a test.

## Work

- Say what you will do and where you will stop. Report anything else you find instead of fixing it.
- One agent edits at a time, and one Cargo command runs at a time.
- Keep scratch work in `/tmp/telmoni/`, and point `TELMONI_CONFIG_DIR` there when you run the CLI.
- Run focused tests, then `cargo xtask check`. Quote failures as they are, without secrets.
- Update `README.md` when users would notice the change.
- Commit with `git commit -s`, a Conventional Commits subject and up to three lines on why. No agent attribution.

## What must stay true

- **The user decides.** They see exactly what an agent asks to do, and what one agent's work tells another, before it happens. An answer goes only to the question that was on screen.
- **Excluded means excluded**, in prompts, notes, summaries and saved copies, also after a retry or restart.
- **One agent writes in a folder at a time.** Only a provider can enforce read-only access, so a mode's name proves nothing.
- **Agent text never passes for Telmoni's.** Clean it with `text::printable`, or `text::exact` for approvals.
- **Old chats stay readable**, with who said what.
- **Every agent joins through ACP.** Version differences stay in `src/acp`, and provider names stay out of `src/chat`.
- **Both chats behave the same.** The screen is in `src/tui`. Permission logic is in `src/chat`.
- **The server decides permissions.** Use only its public `/v1` API. Print a new API key's secret once, alone on stdout.

## Lessons

When the user corrects you, add one line here and tell them.

- Apply `text::printable` once before reading an input as an ID or a displayed name.
- Test terminal interrupts under Dash, CI's shell.
- When only documentation changes, skip `cargo xtask check`.
- Keep test code under 30% of the Rust code. Add a case to an existing test before you write a new one, and break the code once to see it fail.
