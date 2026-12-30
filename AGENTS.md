# Telmoni

`telmoni` is one chat in the terminal shared by the coding agents on this computer, over the Agent Client Protocol. It also operates a Telmoni server: sign-in, workspaces and API keys, with commands shaped like Terraform's. The chat needs no server and no sign-in to one. It runs no models itself. The server is another repository, `../telmoni-server`, and its program is `telmoni-server`. Read `../telmoni-server/AGENTS.md` first: its rules hold here unless this file says otherwise.

## Commands
- Gate: `cargo xtask check` (fmt, clippy `-D warnings`, tests, cargo-deny). Say what ran; quote failures verbatim.
- One test: `cargo test --test chat <name>` (a chat with scripted agents), `--test program` (the built program) or `--test cli` (the server commands, against a stand-in server); `--lib` or `--bin telmoni` for those beside the code.
- Install: `cargo install --path . --locked`.
- Against a real server, from `../telmoni-server`: `cargo xtask check-cli ../telmoni/target/debug/telmoni`.
- Against Cloud, from `../telmoni-cloud`: `cargo xtask check-cli ../telmoni/target/debug/telmoni`.

## Layout
- `src/lib.rs` is the chat, with no command line in it: `acp` (the protocol: `v1` and `v2` have what is each version's own, `shared` an agent's process, agreeing on a version with one and asking what it can do), `agents` (finding local agents, reading the ACP Registry and installing agents), `keeper` (ending all an agent started), `chat` (a file for each part of a chat), `snapshots` (the files before and after a turn, and putting them back) and `text` (what comes from elsewhere, made safe to show in a terminal).
- `src/main.rs` is the program: `commands` (a file for each group), `settings`, and `server` (sign-in and the server's API).
- The chat knows an agent only through the protocol: nothing in `chat` names one, or looks at how it was found, installed or paid for. What joins a chat is a program that speaks ACP. A model behind an API key is to join as one too, never by a second way into the chat. The chat reads only three things the published protocol lacks, and does without each: an agent's plan limit (`_claude/rateLimit`, `chat/usage.rs`), the tokens a turn used (`token_usage`, in the drafts of both versions, and `usage` at the end of a v1 turn, in an older one, `chat/turn.rs`), and what a command prints as it runs (`terminal_output_delta` and `terminal_output` under `_meta`, `chat/output.rs`).
- ACP v1 is the default. v2 stays opt-in while it is in preview: it is offered only where `TELMONI_ACP_V2=1` is set. What differs is in `acp/v1` and `acp/v2` by the same names, and only `acp/shared` picks between them, so a change to v2 stays in its folder. `acp/shared/version.rs` agrees on the version for each connection, for a listing and a chat alike. `acp/v2` puts a v2 agent's tool calls, its questions and the agents it starts in v1's shape, the one the chat draws, records and asks about. `chat` never compares versions: where one works differently, as in how a turn ends, it asks the agent's `Session` or `Protocol`.
- The ACP Registry is the only list of agents that can be installed: one that is new there needs no code here. `resources/acp-path.json` only helps a scan before the first refresh.
- What several places need is written once: use it, and write no second. `private_dir` (`src/lib.rs`) makes a folder for its owner alone: the ones for settings, sign-ins, chats and snapshots are all made by it. `PASSED_OVER` (`snapshots/git.rs`) names what no snapshot holds and no agent is told of, and makes both `covered` and Git's pathspecs. `record_rows` (`chat/record.rs`) reads a chat's record for all that read one: a row has ended once its newline is written. `text::printable` is for what a server or an agent wrote, before it is shown, and `text::exact` for what an agent asks the person to allow in a chat.

## Rules
- Change nothing in `../telmoni-server` or elsewhere unless the user says so for this task, subagents included. Name a route the CLI needs and the server lacks in your report.
- Run the program only with `TELMONI_CONFIG_DIR` set to a folder under `/tmp/telmoni/`: otherwise it uses the person's own agents, chats and sign-ins.

## Conventions
- The package and its program are both `telmoni`.
- Reach the server only through its public API, `/v1` (`../telmoni-server/crates/api/src/v1.rs`), signed in through the browser with PKCE, or by its device flow with `--device`: no API keys, no passwords. What needs the database, such as `migrate`, belongs to `telmoni-server`.
- Every command acts as the signed-in person. The server decides what they may do; the CLI never checks a role itself.
- Results go to stdout; prompts and errors go to stderr.
- `agent list --json` holds no agent's error message or data: they can name the account. An agent's words enter a probe's error only through `refused` (`acp/shared/message.rs`), and `probe_problem` there is what a script is told; the terminal and the chat show the words.
- Send `User-Agent: telmoni-cli/<version> (<os>; <arch>)`, with Rust's names for both: the console names the machine from it, and knows this program only as `telmoni-cli`.
- `check-cli` fixes the commands: `login [HOST]`, `whoami`, `workspace`, `api-key` and `logout`, with their exact lines, `TELMONI_CONFIG_DIR` and exit code 4 when signed out. Read `every_command` in `../telmoni-server/crates/router-tests/src/cli.rs`.

## Git
- As the server's *Git*: commit only when asked, signed off by the developer, no agent signature. No branches, worktrees, pushes or pull requests.
- Only the developer releases, by starting the *Release* workflow on GitHub. Never start it, and never run `cargo publish`.

## Lessons
The server's lessons hold here too.
- Ask before starting a real agent beyond `agent list`: it finds the person's own sign-in even with an empty `HOME` and environment, and each message spends their plan. Test with the scripted agents of `tests/support`.
- Give a review or a fix an end before starting: say what it covers and when it stops. List what else you notice instead of looking wider.
- Read what a person typed through `text::printable` once, before anything is asked of it, where it is to match a name shown that way. Parsed raw as an ID and matched filtered as a name, an ID pasted with a stray character passed for a workspace's name.
