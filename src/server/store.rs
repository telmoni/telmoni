//! The saved sign-ins: `credentials.json`, one bearer and one selected
//! workspace per server, readable by its owner alone.

use std::{
    collections::BTreeMap,
    env,
    fs::{self, File, OpenOptions},
    io::{self, Write as _},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{api::Error, origin::Origin};

#[derive(Default, Serialize, Deserialize)]
pub struct Saved {
    /// The server signed in to last.
    current: Option<String>,
    #[serde(default)]
    servers: BTreeMap<String, SignIn>,
}

#[derive(Serialize, Deserialize)]
pub struct SignIn {
    pub token: String,
    person: Option<Uuid>,
    pub workspace: Option<Uuid>,
}

impl Saved {
    /// Keep the spelling already on disk, including uncompressed IPv6 addresses.
    fn stored_origin(&self, origin: Origin) -> Origin {
        let Some(endpoint) = origin.ipv6_endpoint() else {
            return origin;
        };
        if self.servers.contains_key(origin.as_str()) {
            return origin;
        }
        let mut matches = self
            .servers
            .keys()
            .filter_map(|key| key.parse::<Origin>().ok())
            .filter(|saved| saved.ipv6_endpoint() == Some(endpoint));
        // Older files can have different accounts under different spellings.
        match (matches.next(), matches.next()) {
            (Some(saved), None) => saved,
            _ => origin,
        }
    }

    /// `host`'s sign-in, or the current server's.
    pub fn find(&self, host: Option<Origin>) -> Result<(Origin, &SignIn), Error> {
        let origin = match (host, &self.current) {
            (Some(host), _) => self.stored_origin(host),
            (None, Some(current)) => current
                .parse()
                .map_err(|_| Error::Other("the saved sign-ins name no valid server".into()))?,
            (None, None) => {
                return Err(Error::SignedOut(
                    "you are not signed in: run `telmoni login`".into(),
                ));
            }
        };
        match self.servers.get(origin.as_str()) {
            Some(sign_in) => Ok((origin, sign_in)),
            None => Err(Error::SignedOut(format!(
                "you are not signed in to {origin}: run `telmoni login {origin}`"
            ))),
        }
    }

    /// A selection belongs to this person on this server. Older saved
    /// sessions have no person ID, so a fresh sign-in starts at the default.
    pub fn sign_in(&mut self, origin: &Origin, person: Uuid, token: String) -> Option<String> {
        let origin = self.stored_origin(origin.clone());
        self.current = Some(origin.to_string());
        let old = self.servers.remove(origin.as_str());
        let workspace = old
            .as_ref()
            .filter(|sign_in| sign_in.person == Some(person))
            .and_then(|sign_in| sign_in.workspace);
        self.servers.insert(
            origin.to_string(),
            SignIn {
                token,
                person: Some(person),
                workspace,
            },
        );
        old.map(|sign_in| sign_in.token)
    }

    /// Forget `token` there, unless a newer sign-in has replaced it.
    pub fn sign_out(&mut self, origin: &Origin, token: &str) {
        let held = self.servers.get(origin.as_str());
        if held.is_some_and(|sign_in| sign_in.token == token) {
            self.servers.remove(origin.as_str());
            if self.current.as_deref() == Some(origin.as_str()) {
                self.current = None;
            }
        }
    }

    /// The request may have finished after another command signed in or out.
    pub fn select(&mut self, origin: &Origin, token: &str, workspace: Uuid) -> Result<(), Error> {
        let sign_in = self
            .servers
            .get_mut(origin.as_str())
            .filter(|sign_in| sign_in.token == token)
            .ok_or_else(|| {
                Error::Other(format!(
                    "your sign-in on {origin} changed: workspace {workspace} was not selected"
                ))
            })?;
        sign_in.workspace = Some(workspace);
        Ok(())
    }
}

pub fn read() -> Result<Saved, Error> {
    read_in(&directory()?).map_err(unreadable)
}

/// Change the file under a lock, so two commands at once lose nothing.
pub fn update<T>(change: impl FnOnce(&mut Saved) -> T) -> Result<T, Error> {
    update_in(&directory()?, change).map_err(unreadable)
}

fn unreadable(error: io::Error) -> Error {
    Error::Other(format!("could not use the saved sign-ins: {error}"))
}

const FILE: &str = "credentials.json";

fn read_in(directory: &Path) -> io::Result<Saved> {
    match fs::read(directory.join(FILE)) {
        // A parser's message could quote the file, which holds secrets.
        Ok(text) => serde_json::from_slice(&text).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is not valid", directory.join(FILE).display()),
            )
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Saved::default()),
        Err(error) => Err(error),
    }
}

fn update_in<T>(directory: &Path, change: impl FnOnce(&mut Saved) -> T) -> io::Result<T> {
    telmoni::private_dir(directory)?;
    let lock = File::create(directory.join("credentials.lock"))?;
    lock.lock()?;
    let mut saved = read_in(directory)?;
    let changed = change(&mut saved);
    // Written whole beside the file, then renamed over it.
    let next = directory.join("credentials.json.new");
    match fs::remove_file(&next) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&next)?;
    file.write_all(&serde_json::to_vec_pretty(&saved)?)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&next, directory.join(FILE))?;
    Ok(changed)
}

/// `TELMONI_CONFIG_DIR`, or the platform's place for settings.
pub fn directory() -> Result<PathBuf, Error> {
    let set = |name| {
        env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    if let Some(directory) = set("TELMONI_CONFIG_DIR") {
        return Ok(directory);
    }
    let base = if cfg!(windows) {
        set("APPDATA")
    } else {
        set("XDG_CONFIG_HOME")
            .filter(|path| path.is_absolute())
            .or_else(|| set("HOME").map(|home| home.join(".config")))
    };
    base.map(|base| base.join("telmoni")).ok_or_else(|| {
        Error::Other("no home directory: set TELMONI_CONFIG_DIR to a folder for settings".into())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            Self(env::temp_dir().join(format!("telmoni-store-{}", Uuid::now_v7())))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn origin(text: &str) -> Origin {
        text.parse().unwrap()
    }

    #[test]
    fn each_server_keeps_its_own_sign_in() {
        let scratch = Scratch::new();
        let (own, hosted) = (origin("telmoni.example.com"), Origin::hosted());
        let person = Uuid::now_v7();
        let workspace = Uuid::now_v7();
        update_in(&scratch.0, |saved| {
            assert!(saved.sign_in(&own, person, "own".into()).is_none());
            saved.select(&own, "own", workspace).unwrap();
            assert!(saved.sign_in(&hosted, person, "hosted".into()).is_none());
        })
        .unwrap();
        let saved = read_in(&scratch.0).unwrap();
        assert_eq!(saved.find(None).unwrap().1.token, "hosted");
        let (_, sign_in) = saved.find(Some(own.clone())).unwrap();
        assert_eq!(sign_in.token, "own");
        assert_eq!(sign_in.workspace, Some(workspace));

        update_in(&scratch.0, |saved| {
            let replaced = saved.sign_in(&own, person, "newer".into());
            assert_eq!(replaced.as_deref(), Some("own"));
            assert!(saved.select(&own, "own", Uuid::now_v7()).is_err());
            saved.sign_out(&own, "own");
            assert_eq!(
                saved.find(None).unwrap().1.token,
                "newer",
                "not the newer one"
            );
            assert_eq!(saved.find(None).unwrap().1.workspace, Some(workspace));
            saved.sign_out(&own, "newer");
            assert!(saved.select(&own, "newer", workspace).is_err());
        })
        .unwrap();
        let saved = read_in(&scratch.0).unwrap();
        assert!(matches!(saved.find(None), Err(Error::SignedOut(_))));
        assert!(matches!(saved.find(Some(own)), Err(Error::SignedOut(_))));
        assert_eq!(saved.find(Some(hosted)).unwrap().1.token, "hosted");
    }

    #[test]
    fn equivalent_ipv6_spellings_share_one_sign_in() {
        let mut saved = Saved::default();
        let short = origin("[::1]:3000");
        let long = origin("[0:0:0:0:0:0:0:1]:3000");
        let person = Uuid::now_v7();
        saved.sign_in(&long, person, "first".into());
        assert_eq!(saved.find(Some(short.clone())).unwrap().1.token, "first");
        assert!(saved.find(Some(origin("[::1]:3001"))).is_err());
        assert!(saved.find(Some(origin("https://[::1]:3000"))).is_err());
        assert_eq!(
            saved.sign_in(&short, person, "second".into()).as_deref(),
            Some("first")
        );
        let (server, _) = saved.find(Some(long)).unwrap();
        saved.sign_out(&server, "second");
        assert!(saved.servers.is_empty());
        assert!(saved.current.is_none());
    }

    #[test]
    fn existing_ipv6_sign_ins_for_different_accounts_need_an_exact_match() {
        let saved: Saved = serde_json::from_str(
            r#"{"servers":{
            "http://[::1]":{"token":"one"},
            "http://[0:0:0:0:0:0:0:1]":{"token":"two"}
        }}"#,
        )
        .unwrap();
        assert_eq!(saved.find(Some(origin("[::1]"))).unwrap().1.token, "one");
        assert!(saved.find(Some(origin("[0::1]"))).is_err());
    }

    #[test]
    fn another_person_on_the_same_server_starts_at_their_default() {
        let mut saved = Saved::default();
        let server = Origin::hosted();
        saved.sign_in(&server, Uuid::now_v7(), "first".into());
        saved.select(&server, "first", Uuid::now_v7()).unwrap();
        saved.sign_in(&server, Uuid::now_v7(), "second".into());
        assert_eq!(saved.find(None).unwrap().1.workspace, None);
    }

    #[test]
    fn writers_at_once_lose_nothing() {
        let scratch = Scratch::new();
        std::thread::scope(|scope| {
            for n in 0..8 {
                let directory = &scratch.0;
                scope.spawn(move || {
                    let server = origin(&format!("s{n}.example.com"));
                    update_in(directory, |saved| {
                        saved.sign_in(&server, Uuid::now_v7(), n.to_string());
                    })
                    .unwrap();
                });
            }
        });
        assert_eq!(read_in(&scratch.0).unwrap().servers.len(), 8);
    }

    #[cfg(unix)]
    #[test]
    fn only_its_owner_reads_the_file() {
        use std::os::unix::fs::PermissionsExt as _;
        let scratch = Scratch::new();
        update_in(&scratch.0, |saved| {
            saved.sign_in(&Origin::hosted(), Uuid::now_v7(), "secret".into());
        })
        .unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&scratch.0), 0o700);
        assert_eq!(mode(&scratch.0.join(FILE)), 0o600);
    }

    #[test]
    fn a_damaged_file_is_refused_without_quoting_it() {
        let scratch = Scratch::new();
        fs::create_dir(&scratch.0).unwrap();
        fs::write(scratch.0.join(FILE), r#"{"servers":"private"}"#).unwrap();
        let error = read_in(&scratch.0).err().unwrap().to_string();
        assert!(
            error.contains(FILE) && !error.contains("private"),
            "{error}"
        );
        assert!(update_in(&scratch.0, |_| ()).is_err(), "nor written over");
    }
}
