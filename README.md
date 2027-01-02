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

You can settle on one version for one agent, whatever the others use:

```sh
telmoni agent protocol codex-acp v2     # v2 alone, or v1
telmoni agent protocol codex-acp auto   # agree on one again
```

Telmoni then offers that agent nothing else. If it doesn't speak that version, it isn't started, and Telmoni says why.

`telmoni agent list` shows the prompt inputs and session operations each agent supports over ACP. The check opens no sessions and sends no prompts. These are the agent's capabilities. Telmoni sends text, and [reopens a session](#come-back-to-a-chat) where the agent can.

Some agents only offer models and modes once a chat starts. If the list can't show a choice, it explains why. Use `/model` and `/mode` in the chat to see the current choices.

In `telmoni agent list --json`, `protocolVersion` is the agreed ACP version, `onlyProtocolVersion` is the one you set for the agent, or `null`, and `version` is the agent's release. The `capabilities` object includes session operations, prompt inputs, MCP transports, sign-in checks (`authStatus`) and the ability to list choices before a chat (`sessionOptions`). It is `null` if the agent couldn't be checked. A missing session capability on v2 prevents chat and is explained in `problem`. The separate `signInProblem`, `modelsProblem` and `modesProblem` fields explain gaps in the listing.

When `capabilities` is `null`, all three check problems are `null` too. Check `found` to see whether the agent is still on this computer and `problem` to see why Telmoni couldn't ask it. A timeout on an optional check leaves the agent's version and capabilities available.

JSON omits the agent's error messages and data because they can identify your account. For a refused `initialize`, `problem` gives the method and JSON-RPC code when available, or says the agent is signed out. The terminal listing and chat show the agent's own explanation.

Agents using v1 and v2 can share a chat. If a v2 agent starts another agent, you see that agent's commands and file changes too, and a permission question says which agent is asking. If an agent replaces a message you've already seen, the new text is shown below it, and if it takes one back, Telmoni says so.

What a v2 agent leaves running when its turn ends is listed below the turn. That includes a command left by an agent it started, also after that agent has finished. Work an agent begins between your messages is listed when it begins. A command that finishes later, from either version, is shown when it does, marked as done in the background. One that ends without printing anything more is said to be no longer going. Neither is saved with that turn, and any permission an agent asks for between turns is refused. What the agent you're working with says after its turn has ended is shown and saved as said after the turn, and the next agent is told of it.

A v2 agent reports when its work ends, but not which message the work was for. Telmoni ends the turn when work that began after your message ends with an answer or a failure. If the agent stops without a word, it may have finished something else first, so Telmoni waits a moment for it to begin on your message. Ctrl-C or `/stop` stops the turn during that wait too. If the agent only begins on a stopped message once the turn is over, Telmoni tells it to stop again.

You can add any other ACP agent by its absolute path and the arguments it needs.

```sh
telmoni agent add my-agent --command /usr/local/bin/my-agent -- acp
```

A custom command takes priority, followed by Telmoni's registry install, PATH and ACP editors. If the command you named is gone, its ID doesn't start another program: remove it first. `telmoni agent remove ID` takes the agent off your list and leaves its files in place. You can add it again offline.

Sign in with each agent's own program: `telmoni agent list` shows where that is. For an agent that is signed out, or doesn't say, the list also shows each way to sign in that the agent describes. The JSON field `signInWith` contains that guidance as display text or `null`. `/model` shows it for an agent that says it is signed out. Telmoni never runs the text.

## Chat

```sh
cd my-project
telmoni                             # starts with the first agent you added
telmoni chat --agent codex-acp      # or with another
telmoni chat --lines                # print line by line, without the interactive screen
```

Type a message and press Enter. The agents work in the folder you started in. A line typed during a turn waits until the turn ends. In the line-by-line chat, a line longer than your terminal takes (4,095 bytes on Linux) isn't sent, because its end is lost. Put long text in a file and ask the agent to read it.

On a Unix terminal, the interactive screen shows streaming replies and updates messages and tool calls in place. The screen needs at least 32 columns and 8 rows. Below 14 rows it leaves out its blank rows and lines. Pipes, redirected output and simple terminals keep the line-by-line chat. There, `telmoni` without a command prints its help, so start the chat with `telmoni chat`. Use `--lines` with `chat` or `resume` to choose the line-by-line chat yourself.

In replies, the screen shows Markdown headings (`#` through `######`) and `**bold phrases**` in bold. It uses the agent's colour for inline code between single backticks and code blocks fenced with three backticks. You can read incomplete lines immediately. The markers stay visible, including in the Ctrl-G reader and with `NO_COLOR`.

The top of the screen shows the version, the folder and what is happening. Below that is every agent in the chat with its model. `›` marks the next recipient, `●` an agent that has joined, `○` one that hasn't started, and `✎ can edit` the agent that may change files. An approved `/retry` points to its recipient even while another agent finishes work. When the chat is idle, the next recipient gets the edit sign only if it can write in the folder. The sign disappears while another chat holds the folder and returns when it is free, even if you stopped waiting. A narrow window leaves out models and idle agents first. An empty chat lists commands to start with.

Each agent has a colour for its name, the bar beside its words and the `›` in the message box. An agent's words and tool calls always have that bar, so they can't pass for yours or Telmoni's. Telmoni's own warnings don't. While a question is open, the box says `Answer ›` instead. Under the box are the mode on the left, and the agent, model and effort on the right. `Ask → Plan` means the agent still has to take the mode you picked, and `(not confirmed)` that it never said it did.

The screen uses only your terminal's own text colours and leaves its background alone. Everything shown in colour is also told in words or signs. Set `NO_COLOR` to turn colour off.

| Key | What it does |
| --- | --- |
| Ctrl-G | Opens the reply reader, returns to chat or resumes a paused comparison |
| Ctrl-O | Inspect a message, tool call, file diff or hand-off. Press again to return to chat |
| Ctrl-Y | Request a copy of the selected text in Ctrl-O or the focused answer in Ctrl-G |
| Shift+Tab | Picks the next mode of the agent marked `›`. If you cancel a retry to another agent, its pending mode change is discarded. |
| Page Up, Page Down | Scroll through the chat or a long question |
| Up, Down | Scroll the chat by a row. In most terminals the mouse wheel does this too |
| Ctrl+End | Jump to the bottom of the chat and follow new replies. Your draft and cursor stay put |
| Left, Right, Home, End | Move in what you're typing. Hold Ctrl or Alt with Left or Right to move by a word |
| Backspace, Delete | Delete a character. Alt+Backspace or Ctrl-W deletes a word |
| Ctrl-U, Ctrl-K | Delete the whole input, or what's behind the cursor |
| Ctrl-L | Draws the screen again |
| Ctrl-C | Stop the current turn or cancel a wait. Press again while `Ctrl-C again to exit` is visible to close the chat |
| Ctrl-\ | Ends the chat, also during a turn. Press it again if the chat doesn't end |

When idle, Ctrl-C keeps your draft. The exit hint lasts two seconds on screen, including in the reply reader and details. Another key or a new turn clears it. If the turn you stopped is still stopping, another Ctrl-C closes the chat even after the hint disappears. While the first agent starts, the first press shows the hint and the second exits.

While you read back, the chat keeps your place as agents go on or you resize the terminal. A taller window may show more below your passage. Shrink it again to see the same passage. When there is more below, `Jump to bottom (ctrl+end) ↓` appears above the message box or in the footer on short screens. If an agent shortens or withdraws a reply and you find yourself at the end, `PgDn · follow` means the screen is still holding your place. Press Ctrl+End, scroll down to the end or send a message to follow new output again.

**Inspect work.** Press Ctrl-O to select the last message, tool call, file diff or hand-off in view. Left and Right move between items. Up, Down, Page Up and Page Down scroll within one. Space opens a `▸` row or closes a `▾` row. Ctrl-O returns to your draft and your place in chat. Rows you opened stay open. A question interrupts browsing.

Open a tool call to see its command, reported edits and public output. Warnings stay visible when you close it. In an open call, Tab cycles through the command and each file diff. Additions have a green `+` and removals a red `-`. For `/changes FILE` you can select the turn's changes and the changes since then separately.

**Copy.** Ctrl-Y copies the labelled message, command or file diff. A message keeps its Markdown and line breaks. If tools split an answer, use Ctrl-G to copy the whole numbered reply. A command keeps its arguments and shows hidden controls as escapes. A copied diff is for reading, with its path and change signs. It may not apply as a Git patch.

`Copy requested` means Telmoni sent an OSC 52 clipboard request. Some terminals and multiplexers ignore it. Telmoni never reads your clipboard. If the text exceeds 64 KiB, Telmoni leaves it on screen and sends nothing.

**Check a hand-off.** When approval is needed you can scroll through the proposed context and message before answering. After dispatch a single row names the recipient, summarises the context and shows whether delivery is pending, received, rejected or unknown. Open it to see the submitted blocks, including any edits, in order. Later exclusions affect future sharing. Your local history still shows what went out. Reopening a chat restores recorded hand-offs alongside the last six entries. Tool output is available only in the live chat.

**Read and compare replies.** Press Ctrl-G to open the newest numbered reply. Tab cycles between All and the authors in order of their first reply. Left and Right jump between matching replies. You can read full answers even when reopening a chat shows only a short extract. A reply becomes available when it gets a `/thread` number. Words recorded after the turn get a separate number and the label `after turn`. An interrupted answer with text is marked `partial`.

For example, find Ada's review and press Space to mark it as A. Tab to Ben, choose his review and press Space again to compare them. You can also compare two replies from the same agent. Left and Right move the `*` between A and B. Up, Down, Page Up and Page Down scroll just that answer. Space removes the focused answer and keeps the other marked. Press Space on a marked reply to clear the mark.

Ctrl-G returns to your place in chat and clears the selection. Your draft, cursor and recipient stay as they were. Browsing sends nothing. If a question or file preview interrupts you, the chat stays open afterwards. Press Ctrl-G to resume the same comparison.

`/quit` exits.

When several approvals are waiting, Tab switches between them. Check the command or change and the agent asking for it. Use Page Down to read a long question through to the end. Type your choice and press Enter. Each answer goes only to the question you saw. When that question changes, you must read it and answer again. Your draft stays separate from the answer.

You see what the agent says, each command with the first 40 lines it printed, and each change to a file. What an agent only reads isn't shown.

In the Rust library, `chat::run_with_events` reports what happens in a chat as `acp::AgentEvent`, the same for ACP v1 and v2. The events cover answer text, thinking, tool calls, reported file changes, plans, permission requests and how each one ended, usage, agents an agent started, background work and the end of a turn. Thinking and plans stay out of the line-by-line chat, its saved answers and handoffs.

Each event comes with an `acp::event::Source`: its chat, agent, session and turn. Two agents can use the same ID for a message, a tool call or a request, so keep them by session. Only message text arrives in pieces. Any other event tells how something stands now, so put it in place of what you had. That includes a permission request told again with the same ID: it asks for something else by then, or has other answers.

A permission request holds everything the question does: the call, the answers in the order the chat numbers them, any file it would replace, and what it can destroy and in which folder. The answers are the ones you can pick, which can be fewer than the agent offered. `Permission::chosen` reads a typed answer the way the chat does, and `Permission::answer` gives the line that picks an answer by its number, so a second screen shows and takes the same answers as the terminal.

Use `request.reply(&source, text)` to send a `chat::Event::Answer` for the request you displayed. It carries the source, request ID, revision and typed answer. The chat checks the choice again and discards stale replies. The interactive screen uses this path. A plain input line answers the oldest open request.

When an agent asks for permission, you see everything it told Telmoni it would do, including the whole command or each file and the change to it, whether that replaces a file you have, and the tool it would use. Type the number of your answer, or `yes` or `no`. If the agent changes what it is asking for before you answer, you're asked again. If it stops waiting for an answer, yours isn't sent to anyone. The line-by-line chat holds other output until you answer. The interactive screen keeps the question above the input. It marks each tab in a question or a change with `→`, so you can tell it from spaces.

Some commands can destroy work: `rm`, `git reset --hard`, a database's `DROP`, `terraform destroy` and others like them, also inside another command. The question for one of those says so, with the agent and the folder. Only `yes` in full allows it, and only this once where the agent offers that. Deleting a file with an agent's own tool counts too. An agent decides for itself what it asks about, so Telmoni marks one of these that ran without your `yes`: without a question, after a `no`, or under a `yes` to something else. The mark is below the command, or at the end of the turn if the agent never says that it ended. Telmoni knows the common ones, not all of them. A different working folder, a different deletion target or a second run needs its own approval. If an ACP v2 agent asks about a command without a call ID, Telmoni matches the approval once, to the same command in the same session and turn. If the agent omits the folder when it reports running the command, Telmoni uses the folder in the request.

In the line-by-line chat, Telmoni's questions and notes are bold, and so is the line that names a command or tool. What an agent writes never is, so it can't pass for those. With `NO_COLOR` set, nothing is bold. A row that ends in `\` goes on in the next one.

| In the chat | What it does |
| --- | --- |
| `/model`, `/model 3` | List every agent's models, or pick one. |
| `/mode`, `/mode 2`, `/mode next` | List the working agent's modes, pick one, or go on to the next. |
| `@codex MESSAGE` | Send a message to another agent, which works from then on. |
| `/brief codex` | Show what that agent would be sent to catch up. |
| `/thread`, `/thread 4` | List the chat's messages by number, or show one whole. |
| `/note`, `/note all`, `/note decision: TEXT` | List current notes and recent history, include all older notes, or keep something. |
| `/pin 4`, `/unpin 4` | Have every agent told that message whole, up to 16,000 characters, or stop that. |
| `/exclude 4 @codex`, `/include 4 @codex` | Keep a message from an agent, or let it have it again. |
| `/reviewer @codex MESSAGE` | Require the agent's configured provider mode for a review. |
| `/changes`, `/changes FILE` | Show what the last turn changed, or how one file changed. |
| `/undo`, `/undo all` | Put back the files the last turn's agent reported changing, or every file that changed during it. Asks first. |
| `/redo` | Take back the last `/undo`, unless a later turn has changed files. Asks first. |
| `/stop`, `/keep` | End what goes on in the background, or let it go on beside your messages. A review asks again. |
| `/handoff`, `/retry` | Show the last hand-over, or offer one that was interrupted. |
| `/usage` | Show the tokens each agent said it used, and what it has left of its context and its plan. |
| `/help` | List every command. |
| `/quit`, `/exit` | End the chat. Type it again if an agent doesn't stop. |
| Ctrl-C | Stop the turn, if one is going. In line-by-line chat at a terminal, press again to exit. There is no timeout. Entering a line or starting a new turn resets the warning. |
| Ctrl-\ | End the chat, also during a turn. Press it again if the chat doesn't end. |

If you add text to a chat command that takes no arguments, Telmoni shows how to use it and sends nothing. For example, `/help topic` stays in the chat. To send an agent its own command of the same name, address it explicitly with `/claude /help topic`.

When the chat ends, everything its agents started ends too, even if the chat was killed. Programs that detached themselves from their agent are only found on Linux.

### Hand work to another agent

```text
@codex Review the change to the parser.
```

Begin a message with `@` and an agent to choose who works next. Later messages stay with that agent until you name another. Name it by its ID without `-acp`, by the program you start it with (`@agy` for Antigravity), or by one of its models: `@codex/6-luna`. An `@` can name a file too, so Telmoni says which agent or file each one names before it sends anything. If your message begins with one that names neither, you're asked first. One message goes to one agent.

`/codex MESSAGE` does the same. If the agent that's working has its own command with that name, `/claude /codex` sends it. An agent's own command goes alone. What the agent missed goes with your next message, and you see it first.

Before an agent is told what another was asked or said, you see all it would be sent to catch up, and nothing goes until you say `yes`. That includes an agent that comes back, also after another's turn failed or in a chat you reopen with it, and another agent's message that you pinned. `edit` lets you change it first: Telmoni names the file to edit, then shows you the result and asks again. `/exclude`, `/include`, `/note`, `/pin` and `/unpin` work at the question too, and show you what would go by then. If it has to go once more, because the agent refused the message or stopped, Telmoni writes it anew without your changes, says so and asks you first. The agent already at work is told of what you did yourself, such as a note or a file you edited, without a question, and `/handoff` shows what it was sent. Telmoni tells an agent each thing once:

- The task as you first put it and what the chat [keeps](#keep-what-was-decided). After that, a session gets new or changed notes and the decisions they affect. If shortening a reply could hide a correction to a decision the agent knows, that correction gets space ahead of other proposals. If it still won't fit, Telmoni says the old decision no longer stands. An unrelated note won't send a pin again, even if you edited it out of an earlier hand-over.
- What was said since that agent's last turn. A long answer is told in short, with up to 16 of the lines that settle, correct or rule something out. When several replies compete for space, Telmoni sets aside room for up to three passages per older answer, including reasons and lists. If your own long messages fill that space, the oldest are shortened to make room, unless that would cut off words such as “instead” or “not”. Your messages and Telmoni's updates get first use of the freed space so a later correction can travel with the older answer. Telmoni uses English words such as “agreed” and “corrected” to pick lines, so it can miss a decision. Use `/note` or `/pin` for anything the next agent must know. Long error messages are shortened too.
- What changed in the files, by hand too, and which turns you undid. If files changed during an agent's turn without the agent reporting it, that agent also gets the list with its next message, even after you reopen the chat.
- Where it can look up earlier messages by number, in a copy of the chat written for that agent. The copy follows the same rules as a hand-over: it leaves out what you excluded, and what other agents were asked and said appears there only once you've said `yes` to sending it.

Agents' answers are quoted in it, so none can pass for your words. Telmoni names none of the [files it never copies](#see-and-undo-changes) there, though an agent's answer might. Where an agent says how much context it has left, you see that beside the question, after its turns and in `/usage`. A chat you reopen remembers the last figure, as long as the agent goes on in the same session.

If an agent reaches its plan's limit, Telmoni asks which of your other agents goes on with your message, even if that agent stops meanwhile. Nothing moves until you pick one. A review goes on only with an agent that has a review mode configured. If you choose `wait` after `/quit`, the chat ends when the turn finishes, even if the agent reaches its limit.

`/handoff` shows the last hand-over and whether it was received. If the chat was cut short before the agent answered, `/retry` shows you the message again and sends it once you say yes. What goes before the message is written anew, without the changes you made to it before. If you excluded the message itself from the recipient, Telmoni holds it back on both a retry and a transfer at a plan limit. Use `/include` to allow it again.

An agent can lose its session, for example when a program it runs on crashes. Telmoni then opens another one with it, on the model and mode it starts with, and says so. Send your message again: you see what the agent would be sent to catch up first.

### Keep what was decided

Use `/note` to see the current objective, constraints, decisions and rejected approaches with their reasons. These stay with the thread when you switch agents or reopen the chat.

```text
/note objective: Export invoices (reason: support needs a spreadsheet)
/note constraint: Use the standard library (reason: offline builds)
/note decision: Write CSV (reason: the importer requires it)
/note rejected: JSON (reason: the importer cannot read it)
/note
```

Only you can set the objective. A new objective replaces the previous one. You can also label lines in a message with `Objective:`, `Constraint:`, `Decision:` or `Rejected:`. A reason can go in parentheses as above or on the next line after `Reason:`, `Why:`, `Rationale:` or `Because`. For several reasons, put an indented list under `Reasons:`.

Each note has a number. Use `/note 3: TEXT` to correct the third note and `/note 3 drop` to retire it. Giving the same decision a different explicit reason records your revision and preserves the previous wording in history.

### Track work and open questions

Use `/note` to see open questions, remaining tasks and completed work. It also lists the ten most recent completions, answers, corrections and removals. Use `/note all` for the full history. Each item has a note number and a link to its source. For example, `3. Test the export (#5)` is note 3. Use `/thread 5` to read the message it came from and see which files changed.

```text
/note question: Which encoding does the importer expect?
/note todo: Test the export
/note done: Read the schema
Check the importer's encoding and test the export.
/note 1 answered
/note 2 done
```

In a message, use `Open question:`, `Task:`, `To do:` or `Done:`. A list can go under `Open questions:`, `Remaining tasks:` or `Completed work:`. Markdown checklists work on their own too. An unchecked box (`- [ ]`) opens a task and a checked one (`- [x]`) reports it done. A completion that repeats a task's wording matches that task. Use `Done 3:` or `Answered 3:` to refer to note 3 by number. `Task 3:` doesn't refer to a note. Agents often number their own lists that way, so Telmoni reads that line as ordinary text.

An agent can report that your task is done or your question answered. It stays open until you confirm with `/note 3 done` or `/note 3 answered`. The note keeps its original source and links to the agent's report or your mark. If the work was done in a different turn, `/note 3 done (#5)` links it to message 5, even after the task closed.

A note made with `/note` points to the last message, or to the one you name at its end in brackets, as in `(#2)`. Only that form names a message, so `issue #12` stays part of the note. If the message is an agent's answer, the note says how many files that answer changed, each file counted once. The count stays the same after `/undo`. If you undo some or all of the changes behind a completion, the note and the hand-over say how much was undone and flag the work for another check. A redo updates that warning. A new completion report takes over the link when its turn changes every file still undone from the old one.

### Share notes with other agents

Agents see what stands, which message it came from, what each correction replaced and which message completed the work. A hand-over shows the last three corrections of a note and the last ten notes that are done or no longer stand. The agent's copy of the chat keeps the full history. An objective you marked done or dropped no longer appears as the task.

Use `/note 3: TEXT` or a message labelled `Decision 3:` to correct decision 3. If a reply corrects the same decision twice, the last numbered correction stands, even if it restores the first choice. Both steps stay in the history. The hand-over, the agent's copy and `/thread 4` warn under the original message and name the current replacement. This warning also follows the original task, a pin that quotes the decision and a source you explicitly linked with `(#4)`. If you drop the final replacement, the warning names no successor.

When you exclude a correction or an unpin, an agent that saw the old note learns that it no longer stands, even if the hand-over omits older history. The replacement stays private. If the original note is private but its source is visible, the warning under the source names no note. Confirming or dropping a private note stays private too. If you exclude the message that did the work, the agent still learns that the note is done.

Repeating a corrected decision with `/note decision: TEXT` leaves the current decision in place. Telmoni tells you which note to correct to bring the old decision back. A message such as `Decision: use tabs` that repeats a retired decision also leaves it retired. Telmoni warns you and the receiving agent, and marks the message in `/thread` and later hand-overs. After a drop, you can explicitly add the decision again with `/note decision: TEXT`. Telmoni identifies the earlier note when you do.

Telmoni compares notes of the same kind, ignoring case, spacing, bold or italic emphasis and punctuation around words. It distinguishes `use C#` from `use C++` and `use ','` from `use ';'`. If you repeat a corrected decision as a constraint or a pinned instruction, Telmoni keeps the new note and warns you and the agents that the earlier decision no longer stands.

Only you can pin messages and instructions. Each pin gets a note number in `/note`.

- `/pin 4` and `/pin #4` pin message 4. Agents can read the first 16,000 characters in the hand-over and the rest in their copy of the chat. After `/include`, the next hand-over includes the pin again.
- `/pin TEXT` keeps an instruction verbatim. Use `/note 3: TEXT` to correct pin 3. If it pinned a message, drop the correction before pinning that message again.
- `/unpin #4` always refers to message 4. `/unpin 4` removes that message's pin first. If the message has no pin, it removes pinned instruction 4. If 4 is another message's pin number, Telmoni names that message and leaves its pin in place. When two pins share a number, Telmoni tells you which one stays.
- `/note 3 drop` removes pin 3 by note number, even when the message has a different number.

Agents can propose constraints, decisions and rejected approaches with the same labels. Telmoni keeps up to 12 labelled items per message, including checklists and messages that arrive after a turn ends. A hand-over shows the beginning and end of agent notes longer than 500 characters. The agent’s copy of the chat keeps the full text.

Use `/note 3 keep` or repeat the proposal yourself to confirm it. An agent’s suggested change to your note stays a proposal until you accept it. A corrected decision stays retired when an agent repeats it with a different reason or quotes a shortened hand-over. If an agent reports `Done 3:`, your note stays open until you mark it complete.

`/exclude 4 @codex` keeps message 4, and what was noted from it, out of all that Telmoni tells that agent, also when you retry a message or reopen the chat. That includes a pin of the line that keeps such a note. What the files in the checkout show is separate: an excluded message's changes are still there to read. Without a name, no agent is told. Telmoni clears excluded messages from saved copies, including copies left by agents that are no longer available. After `/include`, a message that never went to that agent is in its copy only once you've said `yes` to sending it. It checks again when you reopen the chat. Telmoni warns you if an agent already has it in its session, or may have it from a message that failed, since that can't be taken back. That agent gets a new session the next time it's started. If the chat's record is damaged where an exclusion may have been, Telmoni says so and keeps everything before that from every agent, until you `/include` it. This isn't a lock: agents run as you, and one that goes looking can read any file you can.

### One agent at a time in a folder

While an agent works in a folder, no other chat's agent works there, nor in a folder above or below it. Chats using confirmed provider review modes can share the folder. Your message waits, and you see which chat it waits for. Ctrl-C stops waiting. Whoever asked first goes first, also before the next message of the chat that's at work. Only Telmoni heeds this: it doesn't hold back an agent you run without it, or your editor.

What an agent leaves running can still change files, and so can a command left by an agent it started. So a message to another agent, a review and `/undo` wait for that as well, and `/stop` ends it. Few agents say what they leave running. On Linux, Telmoni looks for the commands itself, and for what a script of theirs left running in this folder. Work an agent reports beginning between your messages keeps this chat's other agents waiting too, and keeps other chats out of the folder. If another chat is already at work there or waiting for it, Telmoni can't hold the agent back. It takes the folder once it's free.

### Ask for a review

Your agent's provider handles sandboxing and execution permissions. [ACP session modes](https://agentclientprotocol.com/protocol/v1/session-modes) let Telmoni select a mode and check which one is active. The provider defines what each mode allows. A name like `Plan` alone tells you nothing about write access.

Use `/mode` to see the mode IDs. Check the provider's documentation for a mode that blocks writes by the agent, commands and child processes. If it has one, configure its exact ID for that agent before opening the chat.

```text
telmoni agent review-mode <agent-id> <mode-id>
```

Then ask for a review in the chat.

```text
/reviewer @agy Review the change against the plan.
```

Telmoni sends nothing if the agent doesn't offer or confirm the configured mode. This requirement follows the reviewer across messages and reopened chats. Telmoni declines permission requests during a review and asks the agent to stop if it leaves the mode. If `/stop` restarts a reviewer while your message is waiting for a mode check, Telmoni tells you the message was held back. Address the message to that reviewer again so Telmoni can check the new session.

Telmoni also compares [snapshots](#see-and-undo-changes) and warns you if files changed during a review. They can't tell who changed a file, so `/undo` only puts back what the reviewer itself reported changing. If Telmoni can't take a snapshot before or after the review, it tells you. Files it never copies aren't watched.

`/reviewer` shows who reviews. `/reviewer off @agy` ends the requirement and leaves the provider's mode unchanged. Use `/mode` to change it. To remove a setting for future chats, run `telmoni agent review-mode <agent-id> --clear`.

An ordinary `@agy Review …` message can run with normal permissions. In an interactive chat, Telmoni offers the configured mode when you ask another agent this way. Use `/reviewer` whenever you require the provider's read-only mode, including in scripts.

### See and undo changes

`telmoni` takes a snapshot of the folder's files before and after each turn: those Git tracks, and new ones it doesn't ignore. Snapshots are kept with the chat, and your repository's index, branches and commits stay as they are.

`/undo` puts back the files that changed as the last turn's agent reported. Run it again to go back one more turn. If an agent edited a file through a symbolic link, the undo notice follows the original target even if you point the link elsewhere.

You, another chat, or a command the agent ran may also have changed files during the turn. `/undo` names those and leaves them alone, and `/undo all` asks about them as well.

A file you've changed since the turn stays as it is, even if you save it while the others are being put back. So does a file with a second name (a hard link), anything in a Git repository inside the folder, and a file older than the turn that a command moved in, even over another. A file or folder only you could open comes back that way. A change of permissions isn't shown, except whether a file can be run. Where Git began or stopped ignoring a file during the turn, `/changes` says that nothing tells whether it changed. If an undo is cut short, reopen the chat: it tidies up and says which files went back.

This needs a folder in a Git working tree, Git at `/usr/bin/git` and at most 256 MiB of files. Files Git ignores, `.env*`, `credentials.json` and `.credentials.json` are never copied, so they can't be shown or put back. Telmoni fetches nothing from your remote. If a partial clone lacks a `.gitignore` that it needs, it says so and takes no snapshots until `git status` has fetched the file.

### Come back to a chat

```sh
telmoni resume                      # the chats held in this folder
telmoni resume 1798517300-835963    # reopen one, with --agent to choose who works
telmoni search column order         # messages with all these words, in every chat
telmoni forget 1798517300-835963    # delete its record and snapshots
```

Reopen a chat from the folder it started in. Its last messages are shown, and you can still undo its turns. An agent that can reopen its session goes on in it, and is sent only what it missed since, which you see first if another agent worked meanwhile. Another starts afresh, with the model and mode it starts with, so your next message shows you what it would be sent to catch up. A turn that was running when you ended the chat or closed its terminal is kept as far as it went.

If an agent adds to its answer after the turn ends, Telmoni remembers that its session already has those words. If you exclude them from that agent, it starts a fresh session when you reopen the chat.

Chats from earlier versions open too. One that a newer version of Telmoni kept is listed, and only that version can reopen or forget it.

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

`telmoni chat` also takes its messages from a pipe, one a line. The line after a question is its answer, so a message that hands work to another agent is followed by `yes`. If nothing had to be asked, that `yes` isn't sent to the agent. A permission is answered only by a line that comes after the agent asks for it. If a line can't reach the agent or model it names, the lines after it aren't sent to the agent that stayed. Telmoni says so and drops them until one names an agent. When the input ends, the turn in hand finishes, and anything an agent still asks permission for is refused. At a terminal, a chat needs its errors shown there or in one pipe with the results, since that's where it asks you. `telmoni agent list --json` is for programs to read.

## What it keeps

Everything is in `~/.config/telmoni` (`$XDG_CONFIG_HOME/telmoni`, or `%APPDATA%\telmoni` on Windows). `TELMONI_CONFIG_DIR` keeps it elsewhere, and must be an absolute path for agents and chats.

| File | What it holds |
| --- | --- |
| `config.json` | The agents you added, and the ACP version and review mode you set for any of them. |
| `agents/` | Registry installations, their launch settings and the offline PATH cache for each platform. |
| `chats/` | Each chat's messages and snapshots, readable only by you. |
| `shared/` | For each agent, the chats it may read. `telmoni forget` deletes a chat's here too. |
| `folders/` | Which chat works in which folder now, and which ones wait. |
| `credentials.json` | Your sessions on servers, readable only by you. |

## Contributing

Read the [CLI architecture](ARCHITECTURE.md) for how the code fits together and how to test it. Follow the [shared contribution guide](https://github.com/telmoni/.github/blob/main/CONTRIBUTING.md) when submitting a change. Contributions use the project's [Apache 2.0 license](LICENSE) unless you specify otherwise.

[Code of conduct](https://github.com/telmoni/.github/blob/main/CODE_OF_CONDUCT.md) · [Report a vulnerability](https://github.com/telmoni/.github/blob/main/SECURITY.md)
