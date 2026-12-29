//! `telmoni login`, `logout`, `whoami`, `workspace` and `api-key`: the commands
//! that operate a server, as the person signed in to it.

use std::{
    io::{self, Write as _},
    thread,
    time::{Duration, Instant},
};

use telmoni::text::printable;
use uuid::Uuid;

use super::{Done, say};
use crate::server::{
    api::{Client, Error, Me, Poll, Workspace},
    browser,
    origin::Origin,
    store,
};

/// The signed-in client, and the workspace selected on its server.
fn signed_in(host: Option<Origin>) -> Result<(Client, Option<Uuid>), Error> {
    let saved = store::read()?;
    let (origin, sign_in) = saved.find(host)?;
    let client = Client::new(origin, Some(sign_in.token.clone()));
    Ok((client, sign_in.workspace))
}

fn named(me: &Me) -> String {
    let name = me.display_name.as_ref().or(me.name.as_ref());
    printable(&match (name, &me.email) {
        (Some(name), Some(email)) => format!("{name} ({email})"),
        (Some(one), None) | (None, Some(one)) => one.clone(),
        (None, None) => "an unnamed account".into(),
    })
}

/// Through the browser on this computer, or where there is none, by a code to
/// enter in any browser.
pub fn login(host: Option<Origin>, device: bool) -> Done {
    let origin = host.unwrap_or_else(Origin::hosted);
    let client = Client::new(origin.clone(), None);
    let listening = if device || !browser::is_here() {
        None
    } else {
        browser::Listener::new().ok()
    };
    let token = match listening {
        Some(listener) => approved_here(&client, listener)?,
        None => approved_by_code(&client)?,
    };
    keep(&origin, token)
}

fn approved_here(client: &Client, listener: browser::Listener) -> Result<String, Error> {
    let page =
        client.start_browser_sign_in(listener.port(), &listener.challenge(), listener.state())?;
    eprintln!("Opening your browser to sign in. If nothing opens, go to {page}");
    browser::open(&page);
    let verifier = listener.verifier().to_owned();
    client.redeem(&listener.code()?, &verifier)
}

fn approved_by_code(client: &Client) -> Result<String, Error> {
    let device = client.start_sign_in()?;
    // The address without the code in it: typing the code is how a person
    // knows the sign-in is theirs.
    eprintln!(
        "To sign in, open {} and enter the code {}.",
        printable(&device.verification_uri),
        printable(&device.user_code)
    );
    let deadline = Instant::now() + Duration::from_secs(device.expires_in.min(3600));
    let mut interval = device.interval.clamp(1, 60);
    loop {
        let wait = Duration::from_secs(interval);
        thread::sleep(wait.min(deadline.saturating_duration_since(Instant::now())));
        if Instant::now() >= deadline {
            return Err(Error::Other(
                "the code has expired. To try again, repeat the same login command.".into(),
            ));
        }
        match client.poll_sign_in(&device.device_code) {
            Ok(Poll::SignedIn(token)) => return Ok(token),
            Ok(Poll::SlowDown) => interval = (interval + 5).min(60),
            // Back off while the network comes back (RFC 8628 §3.5).
            Ok(Poll::NoResponse) => interval = (interval * 2).min(60),
            Ok(Poll::Pending) => {}
            Err(error) => return Err(error),
        }
    }
}

fn keep(origin: &Origin, token: String) -> Done {
    let client = Client::new(origin.clone(), Some(token.clone()));
    // Verify the new session before replacing a working one.
    let (me, replaced) = client
        .me()
        .and_then(|me| {
            let old = store::update(|saved| saved.sign_in(origin, me.id, token))?;
            Ok((me, old))
        })
        .inspect_err(|_| {
            let _ = client.end_session();
        })?;
    if let Some(old) = replaced {
        // Best effort: it would lapse by itself.
        let _ = Client::new(origin.clone(), Some(old)).end_session();
    }
    say(format!("Signed in to {origin} as {}", named(&me)))
}

/// The saved session is forgotten only once the server has ended it, so a
/// failed sign-out can be tried again.
pub fn logout(host: Option<Origin>) -> Done {
    let (client, _) = signed_in(host)?;
    client.end_session()?;
    let token = client.token().unwrap_or_default();
    store::update(|saved| saved.sign_out(client.origin(), token))?;
    say("Signed out")
}

pub fn whoami(host: Option<Origin>) -> Done {
    let (client, _) = signed_in(host)?;
    let me = client.me()?;
    say(format!("Signed in as {}", named(&me)))?;
    say(format!("Server: {}", client.origin()))
}

// ── workspaces ──────────────────────────────────────────────────────────────

/// The workspace commands act on: the one selected, or until one is, the one
/// made with the account.
fn selected(workspaces: &[Workspace], chosen: Option<Uuid>) -> Option<&Workspace> {
    workspaces.iter().find(|workspace| match chosen {
        Some(id) => workspace.id == id,
        None => workspace.default,
    })
}

fn require_selected(workspaces: &[Workspace], chosen: Option<Uuid>) -> Result<&Workspace, Error> {
    // Never the default in place of one that is gone: that would act on a
    // workspace nobody chose.
    selected(workspaces, chosen).ok_or_else(|| {
        Error::Other(match chosen {
            Some(id) => format!(
                "the selected workspace, {id}, is no longer yours to open: run `telmoni workspace select`"
            ),
            None => "no workspace is selected: run `telmoni workspace select`".into(),
        })
    })
}

/// The workspace typed as an ID or a whole name, which several may share.
fn find<'a>(workspaces: &'a [Workspace], typed: &str) -> Result<&'a Workspace, Error> {
    // What was typed is read through the filter a name is listed through.
    // ⚠ An ID as much as a name: pasted with a character that filter drops,
    // it would else be taken for a name.
    let shown = printable(typed);
    // A stale ID must never pick a different workspace named after it.
    if let Ok(id) = shown.parse::<Uuid>() {
        return workspaces
            .iter()
            .find(|workspace| workspace.id == id)
            .ok_or_else(|| {
                Error::Other(format!(
                    "you have no workspace with ID {id}: see `telmoni workspace list`"
                ))
            });
    }
    // A name is matched as it is listed: one copied from there finds it, and
    // so are found all that are listed alike, whichever of them was typed.
    let matches: Vec<_> = workspaces
        .iter()
        .filter(|workspace| printable(&workspace.name) == shown)
        .collect();
    match matches[..] {
        [one] => Ok(one),
        [] => Err(Error::Other(format!(
            "you have no workspace called {typed}: see `telmoni workspace list`"
        ))),
        _ => Err(Error::Other(format!(
            "{} workspaces are called {typed}: use the ID from `telmoni workspace list`",
            matches.len()
        ))),
    }
}

fn line(workspace: &Workspace) -> String {
    format!("{}  {}", workspace.id, printable(&workspace.name))
}

pub fn list_workspaces(host: Option<Origin>) -> Done {
    let (client, chosen) = signed_in(host)?;
    let workspaces = client.workspaces()?;
    let current = selected(&workspaces, chosen).map(|workspace| workspace.id);
    for workspace in &workspaces {
        let mark = if Some(workspace.id) == current {
            '*'
        } else {
            ' '
        };
        say(format!("{mark} {}", line(workspace)))?;
    }
    Ok(())
}

fn select(client: &Client, workspace: Uuid) -> Done {
    let token = client.token().unwrap_or_default();
    store::update(|saved| saved.select(client.origin(), token, workspace))?
}

pub fn new_workspace(host: Option<Origin>, name: &str) -> Done {
    let (client, _) = signed_in(host)?;
    let workspace = client.create_workspace(name)?;
    select(&client, workspace.id).map_err(|error| {
        Error::Other(format!(
            "created workspace {} but could not select it: {error}",
            workspace.id
        ))
    })?;
    say(line(&workspace)).map_err(|error| {
        Error::Other(format!(
            "created and selected workspace {} but {error}",
            workspace.id
        ))
    })?;
    eprintln!("Created and selected.");
    Ok(())
}

pub fn select_workspace(host: Option<Origin>, typed: &str) -> Done {
    let (client, _) = signed_in(host)?;
    let workspaces = client.workspaces()?;
    let workspace = find(&workspaces, typed)?;
    select(&client, workspace.id)?;
    say(line(workspace))
}

pub fn show_workspace(host: Option<Origin>) -> Done {
    let (client, chosen) = signed_in(host)?;
    say(line(require_selected(&client.workspaces()?, chosen)?))
}

pub fn delete_workspace(host: Option<Origin>, typed: &str, force: bool) -> Done {
    let (client, chosen) = signed_in(host)?;
    let workspaces = client.workspaces()?;
    let workspace = find(&workspaces, typed)?;
    if selected(&workspaces, chosen).is_some_and(|current| current.id == workspace.id) {
        return Err(Error::Other(
            "that workspace is selected: select another before you delete it".into(),
        ));
    }
    let name = printable(&workspace.name);
    if !force {
        eprintln!(
            "This permanently deletes {name} ({}) on {} and everything in it.",
            workspace.id,
            client.origin()
        );
        eprint!("Type its name to confirm: ");
        let mut answer = String::new();
        io::stdin()
            .read_line(&mut answer)
            .map_err(|error| Error::Other(format!("could not read your answer: {error}")))?;
        // Through the filter the name is shown through, like the one typed
        // to find it. ⚠ Before it is looked at: what shows nothing is no name.
        let answer = printable(&answer);
        if answer.trim().is_empty() || answer.trim() != name.trim() {
            return Err(Error::Other("not confirmed: nothing was deleted".into()));
        }
    }
    client.delete_workspace(workspace.id)?;
    say(format!("Deleted {name}"))
}

// ── API keys ────────────────────────────────────────────────────────────────

fn key_workspace(host: Option<Origin>) -> Result<(Client, Workspace), Error> {
    let (client, chosen) = signed_in(host)?;
    let mut workspaces = client.workspaces()?;
    let id = require_selected(&workspaces, chosen)?.id;
    workspaces.retain(|workspace| workspace.id == id);
    Ok((client, workspaces.remove(0)))
}

pub fn list_keys(host: Option<Origin>) -> Done {
    let (client, workspace) = key_workspace(host)?;
    for id in client.keys(workspace.id)? {
        say(id)?;
    }
    Ok(())
}

pub fn create_key(host: Option<Origin>) -> Done {
    let (client, workspace) = key_workspace(host)?;
    let id = Uuid::now_v7();
    let result = client.issue_key(workspace.id, id).and_then(|secret| {
        // A closed pipe here loses the only copy of the key.
        let mut out = io::stdout().lock();
        writeln!(out, "{secret}")
            .and_then(|()| out.flush())
            .map_err(|error| Error::Unclear(format!("could not write the key: {error}")))
    });
    match result {
        Ok(()) => {
            eprintln!(
                "Issued key {id} for {}. Keep the secret now: it is shown only once.",
                printable(&workspace.name)
            );
            Ok(())
        }
        Err(Error::Unclear(reason)) => {
            Err(Error::Other(match client.revoke_key(workspace.id, id) {
                Ok(()) => format!("{reason}. No key was left behind: try again"),
                Err(_) => format!("{reason}. If `telmoni api-key list` shows {id}, revoke it"),
            }))
        }
        Err(error) => Err(error),
    }
}

/// The server also takes an ID it has never seen, so a mistyped one is caught
/// here, before the real key is thought revoked.
pub fn revoke_key(host: Option<Origin>, id: Uuid) -> Done {
    let (client, workspace) = key_workspace(host)?;
    if !client.keys(workspace.id)?.contains(&id) {
        return Err(Error::Other(format!(
            "{} has no active key {id}",
            printable(&workspace.name)
        )));
    }
    client.revoke_key(workspace.id, id)?;
    say(format!("Revoked {id}"))
}
