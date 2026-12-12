//! A chat at a terminal: the line editor, the names listed and the board.

use super::*;

/// A real terminal edits and recalls the submitted message and returns to its original mode.
#[cfg(unix)]
#[test]
fn arrow_keys_edit_the_draft_and_recall_the_last_message() {
    use support::{Step, chunk, done, expect, opening};

    let sandbox = Sandbox::new();
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"abc""#),
        chunk("first accepted"),
        done(3, "end_turn"),
        expect(r#""text":"abc!""#),
        chunk("second accepted"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let mut terminal = OnATerminal::chat(&sandbox, &path);
    terminal.until(b"> ");
    terminal.keys(b"ac\x1b[Db\r");
    terminal.until(b"first accepted");
    terminal.keys(b"\x1b[A\x1b[D\x1b[C!\r");
    terminal.until(b"second accepted");
    terminal.keys(b"\x04");
    terminal.ended();
}

/// A real terminal lists what a `/` draft could become, Tab writes one, and an interrupt clears the list.
#[cfg(unix)]
#[test]
fn a_slash_lists_names_tab_writes_one_and_an_interrupt_clears_the_list() {
    use serde_json::json;
    use support::{Step, expect_all, offering, opening_offering, update};

    let sandbox = Sandbox::new();
    let models = [("alpha", "Alpha"), ("beta", "Beta Two")];
    let mut steps = opening_offering(offering("alpha", &models));
    let opened = steps.pop().unwrap();
    steps.extend([
        update(
            "available_commands_update",
            json!({ "availableCommands": [{ "name": "summarize", "description": "Sum it up" }] }),
        ),
        opened,
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"beta""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering("beta", &models) } })),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let mut terminal = OnATerminal::chat(&sandbox, &path);
    terminal.until(b"> ");
    // The agent's models are known once a line has been taken.
    terminal.keys(b"/runs\r");
    terminal.until(b"Writer");
    terminal.keys(b"/be");
    terminal.until("> /be\r\n  /beta-two  Fake · Beta Two".as_bytes());
    terminal.keys(b"\t");
    terminal.until("> /beta-two\r\n* /beta-two  Fake · Beta Two".as_bytes());
    terminal.keys(b"\r");
    terminal.until(b"(model: Beta Two)");
    terminal.keys(b"/su");
    terminal.until("> /su\r\n  /summarize  Fake · Sum it up".as_bytes());
    // Interrupted with nothing running, the chat ends: its one listed row is cleared first.
    terminal.keys(b"\x03");
    terminal.until(b"\x1b[1A\r\x1b[J");
    terminal.ended();
}

/// At a real terminal `/quit` ends the chat well, the terminal left in the mode it was found in.
#[cfg(unix)]
#[test]
fn quit_typed_at_a_terminal_ends_the_chat() {
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let mut terminal = OnATerminal::chat(&sandbox, &path);
    terminal.until(b"> ");
    terminal.keys(b"hello\r");
    terminal.until(b"hi there");
    terminal.keys(b"/quit\r");
    terminal.ended();
}

/// On a real terminal the board takes the whole screen and reads each key as it is pressed;
/// what the chat says meanwhile waits, and `q` gives the screen back with it, the terminal
/// left in the mode it was found in.
#[cfg(unix)]
#[test]
fn the_board_takes_the_screen_and_q_gives_it_back() {
    use serde_json::json;
    use support::{Step, chunk, done, expect, opening, shell, update};

    let sandbox = Sandbox::new();
    let release = sandbox.root.join("release");
    support::fifo(&release);
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"hello""#),
        update(
            "plan",
            json!({ "entries": [{ "content": "say hi", "priority": "medium", "status": "in_progress" }] }),
        ),
        shell(&format!("/bin/cat '{}' >/dev/null", release.display())),
        chunk("hi there"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let mut terminal = OnATerminal::chat(&sandbox, &path);
    // Lines typed while the agent starts wait for its first turn to end,
    // which here waits for the board.
    terminal.until(b"Fake 1.0");
    terminal.until(b"> ");
    terminal.keys(b"hello\r");
    terminal.until(b"> ");
    terminal.keys(b"/board\r");
    // A screen of its own, the cursor hidden.
    terminal.until(b"\x1b[?1049h\x1b[?25l");
    let taken = terminal.written.borrow().1;
    terminal.until("> Writer · Fake · working  hello".as_bytes());
    terminal.until(b"plan: 0 of 1 done, now: say hi");
    std::fs::write(&release, b"go\n").unwrap();
    terminal.until("> Writer · Fake · idle".as_bytes());
    {
        let (written, shown) = &*terminal.written.borrow();
        let board = String::from_utf8_lossy(&written[taken..*shown]);
        assert!(!board.contains("hi there"), "{board:?}");
    }
    terminal.keys(b"\r");
    terminal.until("Writer · Fake · Up and Down scroll · q goes back to the list".as_bytes());
    terminal.until(b"> hello");
    terminal.until(b"hi there");
    terminal.keys(b"q");
    terminal.until("> Writer · Fake · idle".as_bytes());
    terminal.keys(b"q");
    // The chat's screen comes back as it was, and then what was said meanwhile.
    terminal.until(b"\x1b[?25h\x1b[?1049l");
    terminal.until(b"hi there");
    terminal.until(b"> ");
    // The chat takes lines again.
    terminal.keys(b"/runs\r");
    terminal.until("Writer · Fake · idle".as_bytes());
    terminal.until(b"> ");
    terminal.keys(b"/quit\r");
    terminal.ended();
}

/// A prompt the chat itself stops waiting at leaves a real terminal unless something was typed at it.
#[cfg(unix)]
#[test]
fn a_prompt_left_behind_stays_drawn_only_with_what_was_typed_at_it() {
    use serde_json::json;
    use support::{Step, done, expect, opening, shell};

    let sandbox = Sandbox::new();
    let release = sandbox.root.join("release");
    support::fifo(&release);
    // A turn that asks, and ends with its question open once the test lets it.
    let asking = |message: &str, id: u64| {
        [
            expect(&format!(r#""text":"{message}""#)),
            Step::Send(
                json!({ "jsonrpc": "2.0", "id": message, "method": "session/request_permission",
                "params": { "sessionId": "s1", "toolCall": { "toolCallId": message, "title": "rm -rf build" },
                    "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }] } }),
            ),
            shell(&format!("/bin/cat '{}' >/dev/null", release.display())),
            done(id, "end_turn"),
            expect(r#""outcome":"cancelled""#),
        ]
    };
    let mut steps = opening();
    steps.extend(asking("hello", 3));
    steps.extend(asking("again", 4));
    steps.push(Step::UntilInputCloses);
    let path = added_agent(&sandbox, &steps);
    let mut terminal = OnATerminal::chat(&sandbox, &path);
    // The agent's name is drawn when it starts, before the first line or after.
    terminal.until(b"Fake 1.0");
    terminal.until(b"> ");
    terminal.keys(b"hello\r");
    terminal.until(b"choice? ");
    std::fs::write(&release, b"go\n").unwrap();
    terminal.until(b"> ");
    terminal.keys(b"again\r");
    terminal.until(b"choice? ");
    terminal.keys(b"x");
    terminal.until(b"x");
    std::fs::write(&release, b"go\n").unwrap();
    terminal.until(b"> ");
    // The one an interrupt is typed at stays, as the person left it.
    terminal.keys(b"\x03");
    assert_eq!(
        drawn(&terminal.ended()),
        [
            "Fake 1.0",
            "> hello",
            "? rm -rf build",
            "  1) Allow",
            "> again",
            "? rm -rf build",
            "  1) Allow",
            "choice? x",
            ">"
        ]
    );
}
