//! Stands between a chat and one of its agents, and writes down every line
//! that either says, in the order they pass: `tests/replay.rs` holds the
//! conversation again from that.
//!
//! ⚠ A recording holds all that was said, and what an agent told of the
//! account it works on: whoever keeps one reads it through first.

use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

/// The names that stand in a recording for the folder an agent works in and
/// for its person's own.
const FOLDER: &str = "/project";
const HOME: &str = "/home/you";

/// Runs `command`, and writes what passes to a new file in `dir`.
pub fn record(dir: &str, command: &str, args: &[&str]) -> Result<(), String> {
    let (path, file) = new_file(Path::new(dir)).map_err(|why| format!("{dir}: {why}"))?;
    let mut names = Vec::new();
    let folders = [(env::current_dir().ok(), FOLDER), (env::home_dir(), HOME)];
    for (folder, name) in folders {
        // The folder first: it can be one of its person's own.
        let folder = folder.and_then(|folder| folder.into_os_string().into_string().ok());
        names.extend(folder.filter(|of| of.len() > 1).map(|of| (of, name)));
    }
    let tape = Arc::new(Mutex::new(Tape { file, names }));
    let failed = |why: io::Error| format!("{command}: {why}");
    let mut agent = Command::new(command)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    let (input, output) = (agent.stdin.take(), agent.stdout.take());
    let (Some(input), Some(output)) = (input, output) else {
        return Err(format!("{command} was given no pipes"));
    };
    // It is not waited for: what starts this may keep its end open.
    let sent = Arc::clone(&tape);
    thread::spawn(move || pass("> ", io::stdin().lock(), input, &sent));
    pass("< ", BufReader::new(output), io::stdout().lock(), &tape)
        .map_err(|why| format!("{}: {why}", path.display()))?;
    let ended = agent.wait().map_err(failed)?;
    if ended.success() {
        Ok(())
    } else {
        Err(format!("{command} ended with {ended}"))
    }
}

/// The first of `1.acp`, `2.acp` and so on that is not there yet: an agent can
/// be started more than once, and none is to be written over.
fn new_file(dir: &Path) -> io::Result<(std::path::PathBuf, File)> {
    std::fs::create_dir_all(dir)?;
    let mut n = 1;
    loop {
        let path = dir.join(format!("{n}.acp"));
        match File::create_new(&path) {
            Err(there) if there.kind() == io::ErrorKind::AlreadyExists => n += 1,
            made => return made.map(|file| (path, file)),
        }
    }
}

struct Tape {
    file: File,
    /// What stands in the recording for the folders of whoever makes it.
    names: Vec<(String, &'static str)>,
}

/// Passes on each line `from` says to `to`, written down first: what comes of
/// a line can never stand before it.
fn pass(
    mark: &str,
    mut from: impl BufRead,
    mut to: impl Write,
    tape: &Mutex<Tape>,
) -> io::Result<()> {
    let mut line = Vec::new();
    while from.read_until(b'\n', &mut line)? > 0 {
        {
            let mut tape = tape.lock().unwrap_or_else(|held| held.into_inner());
            let said = String::from_utf8_lossy(&line);
            let mut said = said.trim_end_matches('\n').to_owned();
            for (folder, name) in &tape.names {
                said = said.replace(folder, name);
            }
            tape.file.write_all(format!("{mark}{said}\n").as_bytes())?;
        }
        to.write_all(&line)?;
        to.flush()?;
        line.clear();
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Both sides are written down whole, in the order they passed, with no
    /// folder of whoever recorded them, and each start has a file of its own.
    #[test]
    fn a_recording_holds_both_sides_in_order_and_no_folder() {
        let dir = env::temp_dir().join(format!("telmoni-record-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (path, file) = new_file(&dir).unwrap();
        let tape = Mutex::new(Tape {
            file,
            names: vec![
                ("/home/me/work".to_owned(), FOLDER),
                ("/home/me".to_owned(), HOME),
            ],
        });
        let mut passed = Vec::new();
        let asked = &b"{\"cwd\":\"/home/me/work\"}\n"[..];
        pass("> ", asked, &mut passed, &tape).unwrap();
        // The last line of an agent that dies in the middle of it is kept too.
        let said = &b"{\"path\":\"/home/me/work/a\"}\nnot \xff json: /home/me/b"[..];
        pass("< ", said, &mut passed, &tape).unwrap();
        assert_eq!(passed, [asked, said].concat());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "> {\"cwd\":\"/project\"}\n\
             < {\"path\":\"/project/a\"}\n\
             < not \u{fffd} json: /home/you/b\n"
        );
        let names = [1, 2].map(|n| dir.join(format!("{n}.acp")));
        assert_eq!([path, new_file(&dir).unwrap().0], names);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
