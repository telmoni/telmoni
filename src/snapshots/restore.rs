//! Putting files back as a snapshot has them: whole or not at all, and never
//! over what somebody saved meanwhile.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::Metadata;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Result, anyhow, bail};
use aws_lc_rs::digest;

use super::{Blobs, Held, LINK, Notes, Store, UNKEPT, bytes, repository, runs, within};

/// What starts the name of a file while files are put back: one written
/// before it goes in its place, or one taken out of its place. No snapshot
/// covers a name that starts so.
pub(super) const BESIDE: &str = ".telmoni-put-back-";

/// Why a file is left that is not as it was when the person was asked.
const MOVED_ON: &str = "it changed meanwhile";

/// Why a file is left that has another name in the same place on the disk.
const LINKED: &str = "it has another name (a hard link), which putting it back would split off";

const OUTSIDE: &str = "it is outside this folder";
const NO_FOLDER: &str = "the folder it was in is no folder now";
const A_FOLDER: &str = "a folder is there now";
const FULL_FOLDER: &str = "a folder with other files in it is there now";
const NESTED: &str = "it is in a repository of its own now";

/// A file to put back: what must be there now, and what is to be, each
/// nothing where there is no file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Back {
    pub path: PathBuf,
    pub from: Option<Held>,
    pub to: Option<Held>,
}

/// How files are put back.
pub struct Way<'a> {
    /// What names the files kept beside others meanwhile, so that a putting
    /// back cut short can be told from another and tidied up.
    pub token: &'a str,
    /// A folder left empty is deleted if it was made since then.
    pub since: Option<SystemTime>,
    /// What is known of the files as they are to be.
    pub notes: &'a Notes,
    /// The two names of each file that was renamed: where one stays, the
    /// other does.
    pub renamed: &'a [(PathBuf, PathBuf)],
}

impl Way<'_> {
    /// The file that is to hold what `back` takes away, where it is one of
    /// those that `stay` as they are, `homes` being the files that are to
    /// hold each content: ⚠ without it that would be nowhere.
    fn wanting<'a>(
        &'a self,
        back: &Back,
        homes: &BTreeMap<&str, Vec<&'a Back>>,
        stay: &BTreeSet<&Path>,
    ) -> Option<&'a Path> {
        let (_, held) = back.from.as_ref()?;
        let other = self.renamed.iter().find_map(|(was, is)| match &back.path {
            path if path == was => Some(is.as_path()),
            path if path == is => Some(was.as_path()),
            _ => None,
        });
        if let Some(other) = other.filter(|other| stay.contains(other)) {
            return Some(other);
        }
        let holds = |side: &Option<Held>| side.as_ref().is_some_and(|(_, id)| id == held);
        let homes = homes.get(held.as_str())?;
        let without = |home: &&Back| stay.contains(home.path.as_path()) && !holds(&home.from);
        if holds(&back.to) || !homes.iter().all(without) {
            return None;
        }
        homes.first().map(|home| home.path.as_path())
    }
}

/// What nothing but deletes comes last, and what nothing is taken away for
/// comes first: ⚠ what a file held is then somewhere all the while, also where
/// the putting back is cut short.
fn turn_of(part: &[Back]) -> u8 {
    if part.iter().all(|back| back.from.is_none()) {
        0
    } else if part.iter().any(|back| back.to.is_some()) {
        1
    } else {
        2
    }
}

/// Why a file stays that goes with the one called `name`.
pub fn goes_with(name: &str) -> String {
    format!("it goes with {name}, which stays")
}

/// What has been done to put files back, to undo it where the rest fails.
enum Did {
    Took {
        at: PathBuf,
        aside: PathBuf,
        /// What was checked of it where it stood.
        stamp: Stamp,
    },
    Cleared(PathBuf, std::fs::Permissions),
    Made(PathBuf),
    /// Put in its place, and what it was then: it is nobody's work yet.
    Placed(PathBuf, Stamp),
}

/// What ends the name of a file taken out of its place.
const TAKEN: &str = "-was";

/// What tells a file that was checked from another in its place, or from
/// itself written to since.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    node: Option<(u64, u64)>,
    size: u64,
    written: Option<SystemTime>,
}

impl Stamp {
    pub(super) fn new(found: &Metadata) -> Self {
        Self {
            node: node(found),
            size: found.len(),
            written: found.modified().ok(),
        }
    }

    fn of(at: &Path) -> Option<Self> {
        at.symlink_metadata().ok().map(|found| Self::new(&found))
    }
}

impl Store {
    /// Why `back` would be left as it is, things standing as they do and
    /// the rest of its `part` going with it: nothing when it would not.
    pub fn obstacle(&self, back: &Back, part: &[Back]) -> Option<String> {
        if !within(&back.path) {
            return Some(OUTSIDE.to_owned());
        }
        let goes = |path: &Path| part.iter().any(|it| it.path == path && it.from.is_some());
        let mut folder = PathBuf::new();
        for step in above(&back.path).into_iter().flat_map(Path::components) {
            folder.push(step);
            let at = self.cwd.join(&folder);
            match at.symlink_metadata() {
                Ok(found) if found.is_dir() && repository(&at) => return Some(NESTED.to_owned()),
                Ok(found) if found.is_dir() => {}
                // Missing, or a file that goes: the folder is made again.
                Ok(_) if goes(&folder) => return None,
                Ok(_) => return Some(NO_FOLDER.to_owned()),
                Err(gone) if gone.kind() == ErrorKind::NotFound => break,
                Err(why) => return Some(why.to_string()),
            }
        }
        let why = match (self.cwd.join(&back.path).symlink_metadata(), &back.from) {
            (Ok(found), Some(_)) if found.is_dir() => A_FOLDER,
            (Ok(found), None) if found.is_dir() => {
                if self.only(&back.path, part) {
                    return None;
                }
                FULL_FOLDER
            }
            (Ok(_), None) => UNKEPT,
            (Ok(found), Some(_)) if found.is_file() && names_of(&found) > 1 => LINKED,
            (Ok(_), Some(_)) => return None,
            (Err(gone), from) if gone.kind() == ErrorKind::NotFound => {
                from.as_ref()?;
                MOVED_ON
            }
            (Err(why), _) => return Some(why.to_string()),
        };
        Some(why.to_owned())
    }

    /// Whether the folder `path` holds nothing but files of `part` that go.
    fn only(&self, path: &Path, part: &[Back]) -> bool {
        let Ok(inside) = std::fs::read_dir(self.cwd.join(path)) else {
            return false;
        };
        inside.into_iter().all(|entry| {
            let Ok((name, kind)) =
                entry.and_then(|entry| Ok((entry.file_name(), entry.file_type()?)))
            else {
                return false;
            };
            let path = path.join(name);
            if kind.is_dir() {
                part.iter().any(|back| back.path.starts_with(&path)) && self.only(&path, part)
            } else {
                part.iter()
                    .any(|back| back.path == path && back.from.is_some())
            }
        })
    }

    /// Puts each of `backs`, in the order of their paths, back where it is
    /// as it must be now, and returns the ones left as they are, each with
    /// why. ⚠ No file is written over or deleted where it stands: it is
    /// checked, taken aside, checked to be the same one still, and deleted
    /// only once what replaces it is in its place, or what it held is in the
    /// one that is to hold it. Nothing goes through a link, over a file saved
    /// meanwhile, or into a repository inside.
    pub fn put_back(&self, backs: &[Back], way: &Way<'_>) -> Vec<(PathBuf, String)> {
        let mut parts = Vec::new();
        let mut from = 0;
        while let Some(rest) = backs.get(from..).filter(|rest| !rest.is_empty()) {
            let many = part(rest.iter().map(|back| back.path.as_path()));
            parts.push((from, rest.split_at(many).0));
            from += many;
        }
        parts.sort_by_key(|(_, part)| turn_of(part));
        let mut homes: BTreeMap<&str, Vec<&Back>> = BTreeMap::new();
        for back in backs {
            if let Some((_, held)) = &back.to {
                homes.entry(held).or_default().push(back);
            }
        }
        let mut stay = BTreeSet::new();
        let mut left: Vec<(PathBuf, String)> = Vec::new();
        let mut blobs = self.blobs();
        for (from, part) in parts {
            // What stands in its own way is said first.
            let why = part.iter().find_map(|back| self.obstacle(back, part));
            let why = why.or_else(|| {
                let home = part
                    .iter()
                    .find_map(|back| way.wanting(back, &homes, &stay));
                home.map(|home| goes_with(&home.to_string_lossy()))
            });
            let done = match why {
                Some(why) => Err(anyhow!(why)),
                None => self.swap(part, from, way, &mut blobs),
            };
            if let Err(why) = done {
                let why = format!("{why:#}");
                left.extend(part.iter().map(|back| (back.path.clone(), why.clone())));
                stay.extend(part.iter().map(|back| back.path.as_path()));
            }
        }
        left.sort();
        left
    }

    /// Puts back all of `part`, the first of it the `first`th of all that
    /// are put back, or none of it.
    fn swap(
        &self,
        part: &[Back],
        first: usize,
        way: &Way<'_>,
        blobs: &mut Blobs<'_>,
    ) -> Result<()> {
        let Some(top) = part.first() else {
            return Ok(());
        };
        // What is kept meanwhile is kept outside every folder that may go.
        let beside = folder(&self.cwd, &top.path, None)?;
        let mut did = Vec::new();
        let done = self.swapped(part, first, way, blobs, &beside, &mut did);
        let done = match done {
            Ok(()) => {
                for step in &did {
                    if let Did::Took { aside, .. } = step {
                        let _ = std::fs::remove_file(aside);
                    }
                }
                for back in part.iter().filter(|back| back.to.is_none()) {
                    self.prune(&back.path, way.since);
                }
                Ok(())
            }
            Err(why) => Err(reverted(did, why)),
        };
        for at in first..first + part.len() {
            let _ = std::fs::remove_file(beside.join(called(way.token, at, "")));
        }
        done
    }

    /// Does what `swap` does, up to deleting what it took aside, and says
    /// each step in `did`, to be undone where a later one fails.
    fn swapped(
        &self,
        part: &[Back],
        first: usize,
        way: &Way<'_>,
        blobs: &mut Blobs<'_>,
        beside: &Path,
        did: &mut Vec<Did>,
    ) -> Result<()> {
        let part_of = || (first..).zip(part);
        let mut stamps = Vec::new();
        for back in part {
            if let Some(why) = self.obstacle(back, part) {
                bail!(why);
            }
            let at = self.cwd.join(&back.path);
            let stamp = back.from.as_ref().map(|from| checked(&at, from));
            stamps.push(stamp.transpose()?);
        }
        // Whole first: a failure here has touched nothing.
        let mut ready_for = BTreeMap::new();
        for (index, back) in part_of() {
            if let Some(to) = &back.to {
                let found = self.cwd.join(&back.path).symlink_metadata().ok();
                let now = found
                    .filter(Metadata::is_file)
                    .and_then(|found| opens(&found));
                let was = way.notes.opens.get(&back.path).copied();
                let opens = match (now, was) {
                    // For others no more open than it was then, or is now.
                    (Some(now), Some(was)) => Some(was & (now | 0o700)),
                    (now, was) => now.or(was),
                };
                let ready = beside.join(called(way.token, index, ""));
                ready_for.insert(index, fill(&ready, to, opens, blobs)?);
            }
        }
        for ((index, back), stamp) in part_of().zip(stamps) {
            let Some(stamp) = stamp else {
                continue;
            };
            let at = self.cwd.join(&back.path);
            let aside = beside.join(called(way.token, index, TAKEN));
            std::fs::rename(&at, &aside)?;
            did.push(Did::Took { at, aside, stamp });
        }
        taken_as_checked(did)?;
        for (index, _) in part_of().filter(|(_, back)| back.to.is_none()) {
            // ⚠ Nothing is deleted that could not be put there again.
            let aside = beside.join(called(way.token, index, TAKEN));
            let second = beside.join(called(way.token, index, ""));
            let again = put(&aside, &second).and_then(|()| std::fs::remove_file(second));
            again.map_err(|why| anyhow!("once deleted it could not be put there again: {why}"))?;
        }
        for (index, back) in part_of().filter(|(_, back)| back.to.is_some()) {
            let at = self.cwd.join(&back.path);
            if at.symlink_metadata().is_ok_and(|found| found.is_dir()) {
                self.clear(&back.path, part, did)?;
            }
            folder(&self.cwd, &back.path, Some((did, way.notes)))?;
            let ready = beside.join(called(way.token, index, ""));
            did.push(placed(&ready, at)?);
            if let Some(opens) = ready_for.remove(&index).flatten() {
                open_to(&ready, opens)?;
            }
        }
        // Whoever had one open may have written to it since.
        taken_as_checked(did)
    }

    /// Deletes the folder `path`, and those in it, which held only files of
    /// `part` that were just taken away, or nothing.
    fn clear(&self, path: &Path, part: &[Back], did: &mut Vec<Did>) -> Result<()> {
        let folders: BTreeSet<&Path> = part
            .iter()
            .flat_map(|back| back.path.ancestors().skip(1))
            .filter(|folder| folder.starts_with(path))
            .chain([path])
            .collect();
        // Those inside others first.
        for folder in folders.into_iter().rev() {
            let at = self.cwd.join(folder);
            let opened = at.symlink_metadata()?.permissions();
            if std::fs::remove_dir(&at).is_err() {
                bail!(FULL_FOLDER);
            }
            did.push(Did::Cleared(at, opened));
        }
        Ok(())
    }

    /// Deletes each folder above `path` that is empty and was made since
    /// `since`: one that was there before, or may have been, stays.
    fn prune(&self, path: &Path, since: Option<SystemTime>) {
        let mut folder = above(path);
        while let Some(emptied) = folder {
            let at = self.cwd.join(emptied);
            let made = at.symlink_metadata().and_then(|found| found.created());
            let new = matches!((made, since), (Ok(made), Some(since)) if made >= since);
            if !new || std::fs::remove_dir(&at).is_err() {
                return;
            }
            folder = above(emptied);
        }
    }
}

/// Tidies up in the folder `cwd` after a putting back of `backs` that was cut
/// short, by the `token` it named its files with: a file it had taken aside
/// goes back where nothing stands in its place, `notes` being of the files
/// before it. Returns the ones kept beside what stands there now, which no
/// snapshot is known to hold.
pub fn tidy(cwd: &Path, backs: &[Back], token: &str, notes: &Notes) -> Vec<PathBuf> {
    let mut kept = Vec::new();
    let ours = token
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'-');
    for (index, back) in backs.iter().enumerate().filter(|_| ours) {
        let at = cwd.join(&back.path);
        for above in back.path.ancestors().skip(1) {
            let _ = std::fs::remove_file(cwd.join(above).join(called(token, index, "")));
            let name = above.join(called(token, index, TAKEN));
            let aside = cwd.join(&name);
            if aside.symlink_metadata().is_err() {
                continue;
            }
            // Its own folder may have been cleared for a file.
            let made = folder(cwd, &back.path, Some((&mut Vec::new(), notes)));
            if made.is_ok() && give_back(&aside, &at).is_ok() {
                continue;
            }
            let held = back
                .from
                .as_ref()
                .is_some_and(|from| checked(&aside, from).is_ok());
            if !held || std::fs::remove_file(&aside).is_err() {
                kept.push(name);
            }
        }
    }
    kept
}

/// Checks the folders of `cwd` that `path` is in, each the chat's own and no
/// link: the one it is in, or the nearest that is there. Those missing are
/// made where `made` is given, as closed as its notes say, and told there.
fn folder(cwd: &Path, path: &Path, mut made: Option<(&mut Vec<Did>, &Notes)>) -> Result<PathBuf> {
    if !within(path) {
        bail!(OUTSIDE);
    }
    let mut folder = PathBuf::new();
    for part in above(path).into_iter().flat_map(Path::components) {
        let next = folder.join(part);
        let at = cwd.join(&next);
        match at.symlink_metadata() {
            Ok(found) if found.is_dir() && repository(&at) => bail!(NESTED),
            Ok(found) if found.is_dir() => {}
            Ok(_) => bail!(NO_FOLDER),
            Err(gone) if gone.kind() == ErrorKind::NotFound => {
                let Some((did, notes)) = made.as_mut() else {
                    return Ok(cwd.join(folder));
                };
                make(&at, notes.opens.get(&next).copied())?;
                did.push(Did::Made(at));
            }
            Err(why) => return Err(why.into()),
        }
        folder = next;
    }
    Ok(cwd.join(folder))
}

/// Makes the folder `at`, to be opened by those `opens` says, where that is
/// known; by its owner in any case, who is to put files in it.
#[cfg(unix)]
fn make(at: &Path, opens: Option<u32>) -> std::io::Result<()> {
    let mut folder = std::fs::DirBuilder::new();
    if let Some(opens) = opens {
        std::os::unix::fs::DirBuilderExt::mode(&mut folder, opens | 0o700);
    }
    folder.create(at)
}

#[cfg(not(unix))]
fn make(at: &Path, _: Option<u32>) -> std::io::Result<()> {
    std::fs::create_dir(at)
}

/// How many of `paths`, in their order, go with the first: those inside it,
/// where a file and a folder traded places. They are put back together.
pub fn part<'a>(mut paths: impl Iterator<Item = &'a Path>) -> usize {
    let Some(first) = paths.next() else {
        return 0;
    };
    1 + paths.take_while(|path| path.starts_with(first)).count()
}

/// What starts and what may end the name of a file kept beside another
/// while the `index`th file is put back.
fn called(token: &str, index: usize, end: &str) -> String {
    format!("{BESIDE}{token}-{index}{end}")
}

/// Checks that each file taken aside is still the one that was checked.
fn taken_as_checked(did: &[Did]) -> Result<()> {
    for step in did {
        if let Did::Took { aside, stamp, .. } = step
            && Stamp::of(aside).as_ref() != Some(stamp)
        {
            bail!(MOVED_ON);
        }
    }
    Ok(())
}

/// Undoes `did`, the last step first, and returns `why` with what could not
/// be: ⚠ what somebody saved meanwhile stays, whichever name it has by then.
fn reverted(did: Vec<Did>, why: anyhow::Error) -> anyhow::Error {
    let mut why = why;
    for step in did.into_iter().rev() {
        match step {
            Did::Placed(at, stamp) => {
                if Stamp::of(&at) == Some(stamp) {
                    let _ = std::fs::remove_file(at);
                }
            }
            Did::Made(folder) => {
                let _ = std::fs::remove_dir(folder);
            }
            Did::Cleared(folder, opened) => {
                let _ = std::fs::create_dir(&folder);
                let _ = std::fs::set_permissions(folder, opened);
            }
            Did::Took { at, aside, stamp } => {
                if give_back(&aside, &at).is_ok() {
                    continue;
                }
                // The store holds what was checked, and nothing else does this.
                if Stamp::of(&aside) == Some(stamp) && std::fs::remove_file(&aside).is_ok() {
                    continue;
                }
                let name = aside.file_name().unwrap_or_default().to_string_lossy();
                why = anyhow!("{why:#}; what was there is kept beside it as {name}");
            }
        }
    }
    why
}

/// Puts the file `aside` back at `at`, where nothing may stand but itself:
/// it has both names for a moment.
fn give_back(aside: &Path, at: &Path) -> std::io::Result<()> {
    let same = |a: &Metadata, b: &Metadata| node(a).is_some() && node(a) == node(b);
    match put(aside, at) {
        Ok(()) => std::fs::remove_file(aside),
        Err(why) if why.kind() == ErrorKind::AlreadyExists => {
            if same(&aside.symlink_metadata()?, &at.symlink_metadata()?) {
                return std::fs::remove_file(aside);
            }
            Err(why)
        }
        // Where a file can have no second name, for a moment even.
        Err(why) => match at.symlink_metadata() {
            Err(gone) if gone.kind() == ErrorKind::NotFound => std::fs::rename(aside, at),
            _ => Err(why),
        },
    }
}

/// Puts the file `ready` in its place `at`. ⚠ Never over what was saved
/// there meanwhile.
fn placed(ready: &Path, at: PathBuf) -> Result<Did> {
    let stamp = Stamp::new(&ready.symlink_metadata()?);
    match put(ready, &at) {
        Err(why) if why.kind() == ErrorKind::AlreadyExists => bail!(MOVED_ON),
        Err(why) => {
            bail!("nothing can be put there without the risk of writing over a file: {why}")
        }
        Ok(()) => {}
    }
    // A file is the same one, so that what is saved in it from here on is
    // told by its stamp; a link is one like it, which nothing is saved in.
    let link = Stamp::of(&at).filter(|_| at.is_symlink());
    Ok(Did::Placed(at, link.unwrap_or(stamp)))
}

/// Makes `ready`, a new file, what the store holds under `to`: a link for
/// the mode of one, else a file, which can be run if its mode says so.
/// `known` is who could open the file before, when that is known. Returns who
/// is to open it in its place: ⚠ until then its owner alone, since the folder
/// it is for may be closed to others, and the one it waits in is not.
fn fill(ready: &Path, to: &Held, known: Option<u32>, blobs: &mut Blobs<'_>) -> Result<Option<u32>> {
    let (mode, id) = to;
    if *mode == LINK {
        let mut target = Vec::new();
        blobs.copy(id, u64::MAX, &mut target)?;
        link(&target, ready)?;
        return Ok(None);
    }
    let runs = mode & 0o111 != 0;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, if runs { 0o777 } else { 0o666 });
    let mut file = options.open(ready)?;
    // As a new one is opened, where nothing else is known.
    let opens = known.or(opens(&file.metadata()?)).map(|opens| match runs {
        // Whoever may read a file that runs may run it, as Git has it.
        true => opens | ((opens & 0o444) >> 2),
        false => opens & !0o111,
    });
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    blobs.copy(id, u64::MAX, &mut file)?;
    // On the disk before what it replaces is deleted.
    file.sync_data()?;
    Ok(opens)
}

/// Lets those `opens` says open the file `ready`, which has its place by now,
/// and takes the name it waited under from it first. ⚠ By the file and not by
/// its place, where somebody may have saved another meanwhile.
#[cfg(unix)]
fn open_to(ready: &Path, opens: u32) -> std::io::Result<()> {
    let file = std::fs::File::open(ready)?;
    std::fs::remove_file(ready)?;
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(opens))
}

#[cfg(not(unix))]
fn open_to(_ready: &Path, _opens: u32) -> std::io::Result<()> {
    Ok(())
}

/// Checks that what is at `at` is what `held` names, whole, and returns
/// what tells if it is written to after.
fn checked(at: &Path, held: &Held) -> Result<Stamp> {
    let found = at.symlink_metadata()?;
    if found.is_file() && names_of(&found) > 1 {
        bail!(LINKED);
    }
    let is = as_held(at, &found, &held.1)?;
    let stamp = Stamp::new(&found);
    if is != *held || Stamp::of(at).as_ref() != Some(&stamp) {
        bail!(MOVED_ON);
    }
    Ok(stamp)
}

/// Whether the file `path` of the folder `cwd` is as `held` names it: not
/// there, where that is nothing.
pub fn stands(cwd: &Path, path: &Path, held: Option<&Held>) -> bool {
    let at = cwd.join(path);
    match (at.symlink_metadata(), held) {
        (Ok(found), Some(held)) => as_held(&at, &found, &held.1).is_ok_and(|is| is == *held),
        (Ok(found), None) => found.is_dir(),
        (Err(why), held) => held.is_none() && gone(&why),
    }
}

/// Those of `backs`, files of the folder `cwd`, that are to hold what one of
/// them did before they were begun to be put back, and none does now.
pub fn nowhere<'a>(cwd: &Path, backs: &'a [Back]) -> Vec<&'a Path> {
    fn held(side: &Option<Held>) -> Option<&str> {
        side.as_ref().map(|(_, id)| id.as_str())
    }
    let was: BTreeSet<&str> = backs.iter().filter_map(|back| held(&back.from)).collect();
    let Some(like) = was.first() else {
        return Vec::new();
    };
    let now = backs.iter().filter_map(|back| {
        let at = cwd.join(&back.path);
        let (_, id) = as_held(&at, &at.symlink_metadata().ok()?, like).ok()?;
        Some(id)
    });
    let now: BTreeSet<String> = now.collect();
    let lost =
        |back: &&Back| held(&back.to).is_some_and(|id| was.contains(id) && !now.contains(id));
    let lost = backs.iter().filter(lost);
    lost.map(|back| back.path.as_path()).collect()
}

/// The file or link `found` at `at` as a snapshot would hold it, its content
/// named as `like` is.
fn as_held(at: &Path, found: &Metadata, like: &str) -> Result<Held> {
    if found.is_symlink() {
        let target = std::fs::read_link(at)?;
        let target = bytes(&target);
        let name = blob_name(&mut &*target, target.len() as u64, like)?;
        return Ok((LINK, name));
    }
    if !found.is_file() {
        bail!(A_FOLDER);
    }
    let mode = if runs(found) { 0o100_755 } else { 0o100_644 };
    let mut file = std::fs::File::open(at)?;
    Ok((mode, blob_name(&mut file, found.len(), like)?))
}

/// The name Git gives the `size` bytes of `from`, of the kind `like` is.
fn blob_name(from: &mut dyn Read, size: u64, like: &str) -> std::io::Result<String> {
    let kind = if like.len() == 64 {
        &digest::SHA256
    } else {
        // Git's own choice of name, which nothing here takes for proof.
        &digest::SHA1_FOR_LEGACY_USE_ONLY
    };
    let mut name = digest::Context::new(kind);
    name.update(format!("blob {size}\0").as_bytes());
    let mut piece = vec![0; 1 << 16];
    loop {
        let read = from.read(&mut piece)?;
        if read == 0 {
            break;
        }
        name.update(piece.get(..read).unwrap_or_default());
    }
    let name = name.finish();
    Ok(name
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// The folder the store `dir` is kept in, from `cwd`, when it is inside
/// it: the empty path when it is `cwd` itself, so nothing there is covered.
pub(super) fn own(dir: &Path, cwd: &Path) -> Option<PathBuf> {
    let kept = dir.parent()?.canonicalize().ok()?;
    let cwd = cwd.canonicalize().ok()?;
    kept.strip_prefix(&cwd).ok().map(Path::to_owned)
}

/// The folder `path` is in, when that is not the chat's own.
pub(super) fn above(path: &Path) -> Option<&Path> {
    path.parent().filter(|above| !above.as_os_str().is_empty())
}

/// Whether `why` says that nothing is there, and not that it cannot be told.
pub(super) fn gone(why: &std::io::Error) -> bool {
    matches!(why.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

/// Gives the file `from` the name `to` too, or makes the same link there:
/// an error where anything stands there already.
#[cfg(unix)]
fn put(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if tests::ONE_NAME.get() {
        return Err(ErrorKind::PermissionDenied.into());
    }
    if from.symlink_metadata()?.is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)
    } else {
        std::fs::hard_link(from, to)
    }
}

/// Makes a link at `at` that leads to `target`.
#[cfg(unix)]
fn link(target: &[u8], at: &Path) -> Result<()> {
    let target = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(target);
    Ok(std::os::unix::fs::symlink(target, at)?)
}

/// Where on the disk a file is.
#[cfg(unix)]
fn node(found: &Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((found.dev(), found.ino()))
}

/// How many names a file has.
#[cfg(unix)]
fn names_of(found: &Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::nlink(found)
}

/// Who may open a file.
#[cfg(unix)]
pub(super) fn opens(found: &Metadata) -> Option<u32> {
    Some(std::os::unix::fs::PermissionsExt::mode(&found.permissions()) & 0o777)
}

// Off Unix there is no `/usr/bin/git`, so no store and no file to put back:
// what follows only lets the rest be built there.
#[cfg(not(unix))]
fn put(_from: &Path, _to: &Path) -> std::io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}

#[cfg(not(unix))]
fn link(_target: &[u8], _at: &Path) -> Result<()> {
    bail!("a link cannot be made here")
}

#[cfg(not(unix))]
fn node(_found: &Metadata) -> Option<(u64, u64)> {
    None
}

#[cfg(not(unix))]
fn names_of(_found: &Metadata) -> u64 {
    1
}

#[cfg(not(unix))]
pub(super) fn opens(_found: &Metadata) -> Option<u32> {
    None
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::super::tests::{World, beside, held, paths, take};
    use super::*;

    thread_local! {
        /// Stands for a disk on which a file can have one name only.
        pub(super) static ONE_NAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// What puts `names` back from how the snapshot `now` has them to how
    /// `target` does.
    fn backs(store: &Store, now: &str, target: &str, names: &[PathBuf]) -> Vec<Back> {
        let (now, target) = (store.entries(now).unwrap(), store.entries(target).unwrap());
        let mut names = names.to_vec();
        names.sort();
        let back = |path: PathBuf| Back {
            from: now.get(&path).cloned(),
            to: target.get(&path).cloned(),
            path,
        };
        names.into_iter().map(back).collect()
    }

    /// Puts `backs` back, any folder left empty taken for a new one.
    fn put_back(store: &Store, backs: &[Back]) -> Vec<(PathBuf, String)> {
        let way = Way {
            token: "1-2",
            since: Some(SystemTime::UNIX_EPOCH),
            notes: &Notes::default(),
            renamed: &[],
        };
        store.put_back(backs, &way)
    }

    /// Files are put back as a snapshot has them: what they held, whether
    /// they run, a link as a link, a deleted file made again and a new one
    /// deleted with the folders it leaves empty. A file not named is left.
    #[test]
    fn files_are_put_back_as_a_snapshot_has_them() {
        let world = World::new();
        world.write("keep.txt", b"kept\n");
        world.write("edit.txt", b"private\n");
        world.chmod("edit.txt", 0o600);
        world.write("d/only/gone.txt", b"going\n");
        world.write("run.sh", b"#!/bin/sh\n");
        world.chmod("run.sh", 0o755);
        symlink("keep.txt", world.work().join("link")).unwrap();
        let store = world.store();
        let first = take(&store);

        world.write("edit.txt", b"changed\n");
        std::fs::remove_dir_all(world.work().join("d")).unwrap();
        world.write("made/deep/new.txt", b"new\n");
        world.write("run.sh", b"#!/bin/sh\nexit 1\n");
        world.chmod("run.sh", 0o644);
        std::fs::remove_file(world.work().join("link")).unwrap();
        world.write("link", b"a file now\n");
        world.write("other.txt", b"the person's own\n");
        let second = take(&store);

        let changed = store.changes(&second, &first).unwrap();
        let back: Vec<PathBuf> = changed
            .iter()
            .map(|change| change.path.clone())
            .filter(|path| path != Path::new("other.txt"))
            .collect();
        assert_eq!(back.len(), 5, "{changed:?}");
        let back = backs(&store, &second, &first, &back);
        assert_eq!(put_back(&store, &back), []);

        assert_eq!(world.read("edit.txt"), b"private\n");
        assert_eq!(world.mode("edit.txt"), 0o600);
        assert_eq!(world.read("d/only/gone.txt"), b"going\n");
        assert!(!world.work().join("made").exists());
        assert_eq!(world.read("run.sh"), b"#!/bin/sh\n");
        assert_eq!(world.mode("run.sh") & 0o111, 0o111);
        let link = world.work().join("link");
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_link(link).unwrap(), Path::new("keep.txt"));
        assert_eq!(world.read("other.txt"), b"the person's own\n");
        let third = take(&store);
        let left = store.changes(&first, &third).unwrap();
        assert_eq!(left.len(), 1, "{left:?}");
        assert_eq!(left.first().unwrap().path, Path::new("other.txt"));
        // Nothing is left over from the writing.
        assert_eq!(beside(&world), Vec::<PathBuf>::new());
    }

    /// Nothing is written or deleted through a link that stands where a
    /// folder was, nor over a folder that stands where a file was: each is
    /// left, with why, and the rest are put back.
    #[test]
    fn nothing_is_put_back_through_a_link_or_over_a_folder() {
        let world = World::new();
        world.write("d/f.txt", b"inside\n");
        world.write("g.txt", b"g\n");
        world.write("h/i.txt", b"i\n");
        let store = world.store();
        let first = take(&store);

        let outside = world.0.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("f.txt"), b"theirs\n").unwrap();
        std::fs::write(outside.join("new.txt"), b"theirs too\n").unwrap();
        std::fs::remove_dir_all(world.work().join("d")).unwrap();
        symlink(&outside, world.work().join("d")).unwrap();
        std::fs::remove_file(world.work().join("g.txt")).unwrap();
        world.write("g.txt/mine", b"mine\n");
        std::fs::remove_dir_all(world.work().join("h")).unwrap();
        let now = take(&store);

        let mut asked = backs(
            &store,
            &now,
            &first,
            &paths(&["d/f.txt", "g.txt", "h/i.txt"]),
        );
        // One that would be deleted, by a name that leads elsewhere.
        for path in ["../up.txt", "d/new.txt"] {
            asked.push(Back {
                path: PathBuf::from(path),
                from: store.entries(&first).unwrap().remove(Path::new("g.txt")),
                to: None,
            });
        }
        asked.sort_by(|one, other| one.path.cmp(&other.path));
        // What would be left is told beforehand as it is found after.
        let foretold: Vec<(PathBuf, String)> = asked
            .iter()
            .filter_map(|back| {
                let why = store.obstacle(back, std::slice::from_ref(back))?;
                Some((back.path.clone(), why))
            })
            .collect();
        let left = put_back(&store, &asked);
        assert_eq!(foretold, left);
        let no_folder = "the folder it was in is no folder now".to_owned();
        assert_eq!(
            left,
            [
                (
                    PathBuf::from("../up.txt"),
                    "it is outside this folder".to_owned()
                ),
                (PathBuf::from("d/f.txt"), no_folder.clone()),
                (PathBuf::from("d/new.txt"), no_folder),
                (
                    PathBuf::from("g.txt"),
                    "a folder with other files in it is there now".to_owned()
                ),
            ]
        );
        assert_eq!(std::fs::read(outside.join("f.txt")).unwrap(), b"theirs\n");
        assert_eq!(
            std::fs::read(outside.join("new.txt")).unwrap(),
            b"theirs too\n"
        );
        assert_eq!(world.read("g.txt/mine"), b"mine\n");
        assert_eq!(world.read("h/i.txt"), b"i\n");
        // A link that stands for a folder hides what is behind it from a snapshot too.
        let second = take(&store);
        assert_eq!(held(&store, &second), ["d", "g.txt/mine", "h/i.txt"]);
    }

    /// A file put back keeps who may read and write what was found in its
    /// place: one that runs can be run by whoever may read it and no one
    /// else, and one that does not run is run by no one.
    #[test]
    fn a_file_put_back_runs_for_those_who_may_read_it_or_for_no_one() {
        let world = World::new();
        world.write("mine.sh", b"#!/bin/sh\n");
        world.chmod("mine.sh", 0o700);
        world.write("plain.txt", b"plain\n");
        let store = world.store();
        let first = take(&store);
        world.write("mine.sh", b"#!/bin/sh\nexit 1\n");
        world.chmod("mine.sh", 0o600);
        world.write("plain.txt", b"changed\n");
        world.chmod("plain.txt", 0o755);
        let second = take(&store);
        let back = backs(&store, &second, &first, &paths(&["mine.sh", "plain.txt"]));
        assert_eq!(put_back(&store, &back), []);
        assert_eq!(world.read("mine.sh"), b"#!/bin/sh\n");
        assert_eq!(world.mode("mine.sh"), 0o700);
        assert_eq!(world.read("plain.txt"), b"plain\n");
        assert_eq!(world.mode("plain.txt"), 0o644);
    }

    /// A file the store no longer holds whole is neither shown nor put
    /// back: what is there stays as it is, with nothing left beside it, and
    /// the other files are put back.
    #[test]
    fn a_file_the_store_no_longer_holds_whole_is_left_as_it_is() {
        let world = World::new();
        world.write("a.txt", b"one\n");
        world.write("b.txt", b"one b\n");
        let store = world.store();
        let first = take(&store);
        world.write("a.txt", b"two\n");
        world.write("b.txt", b"two b\n");
        let second = take(&store);
        let mut entries = store.entries(&first).unwrap();
        let (_, id) = entries.remove(Path::new("a.txt")).unwrap();
        let (folder, file) = id.split_at(2);
        let objects = world.0.join("store").join("objects");
        std::fs::remove_file(objects.join(folder).join(file)).unwrap();

        let why = "its snapshot is no longer whole".to_owned();
        let read = store.read(&first, Path::new("a.txt"), 1024);
        assert_eq!(format!("{:#}", read.unwrap_err()), why);
        let back = backs(&store, &second, &first, &paths(&["a.txt", "b.txt"]));
        let left = put_back(&store, &back);
        assert_eq!(left, [(PathBuf::from("a.txt"), why)]);
        assert_eq!(world.read("a.txt"), b"two\n");
        assert_eq!(world.read("b.txt"), b"one b\n");
        let mut names: Vec<_> = std::fs::read_dir(world.work())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, [".git", "a.txt", "b.txt"]);
    }

    /// Names and bytes are kept as they are: no name is read as an option
    /// or split at a space or a line's end, and no line ending or filter the
    /// folder's attributes name changes what a file holds.
    #[test]
    fn odd_names_and_bytes_are_kept_as_they_are() {
        let world = World::new();
        let mut names = vec![
            "a b.txt".to_owned(),
            "-dash".to_owned(),
            "--output=x".to_owned(),
            "new\nline".to_owned(),
            "tab\there".to_owned(),
            "ünï.txt".to_owned(),
            ".hidden".to_owned(),
            "f.x".to_owned(),
        ];
        world.write(
            ".gitattributes",
            b"* text=auto eol=lf\n*.x filter=missing\n",
        );
        for name in &names {
            world.write(name, b"one\r\ntwo\r\n");
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            let name = std::ffi::OsStr::from_bytes(b"caf\xe9");
            std::fs::write(world.work().join(name), b"one\r\ntwo\r\n").unwrap();
        }
        names.push(".gitattributes".to_owned());
        let store = world.store();
        let first = take(&store);
        let all = store.entries(&first).unwrap();
        assert_eq!(
            all.len(),
            names.len() + usize::from(cfg!(target_os = "linux"))
        );
        for name in &names[..8] {
            let read = store.read(&first, Path::new(name), 64).unwrap();
            assert_eq!(read.unwrap(), b"one\r\ntwo\r\n", "{name:?}");
        }

        let every: Vec<PathBuf> = all.keys().cloned().collect();
        for path in every.iter().skip(1).step_by(2) {
            std::fs::remove_file(world.work().join(path)).unwrap();
        }
        for path in every.iter().step_by(2) {
            std::fs::write(world.work().join(path), b"changed\n").unwrap();
        }
        let second = take(&store);
        assert_eq!(store.changes(&first, &second).unwrap().len(), every.len());
        assert_eq!(
            put_back(&store, &backs(&store, &second, &first, &every)),
            []
        );
        assert_eq!(take(&store), first);
        for name in &names[..8] {
            assert_eq!(world.read(name), b"one\r\ntwo\r\n", "{name:?}");
        }
        assert!(store.read(&first, Path::new("a b.txt"), 4).is_err());
    }

    /// A folder and a file can trade places between two snapshots, and are
    /// put back as they were.
    #[test]
    fn a_folder_and_a_file_can_trade_places() {
        let world = World::new();
        world.write("x", b"a file\n");
        world.write("y/z", b"in a folder\n");
        let store = world.store();
        let first = take(&store);
        std::fs::remove_file(world.work().join("x")).unwrap();
        world.write("x/inner", b"now in a folder\n");
        std::fs::remove_dir_all(world.work().join("y")).unwrap();
        world.write("y", b"now a file\n");
        let second = take(&store);
        assert_eq!(held(&store, &second), ["x/inner", "y"]);
        let back: Vec<PathBuf> = store
            .changes(&second, &first)
            .unwrap()
            .into_iter()
            .map(|change| change.path)
            .collect();
        assert_eq!(back, paths(&["x", "x/inner", "y", "y/z"]));
        let back = backs(&store, &second, &first, &back);
        assert_eq!(put_back(&store, &back), []);
        assert_eq!(world.read("x"), b"a file\n");
        assert_eq!(world.read("y/z"), b"in a folder\n");
        assert_eq!(take(&store), first);
        assert_eq!(beside(&world), Vec::<PathBuf>::new());
    }

    /// A file comes back where a folder that took its place is empty by now,
    /// and not where that holds anything else: then all of what goes with
    /// it stays as it is.
    #[test]
    fn a_file_comes_back_in_place_of_a_folder_only_where_that_is_empty() {
        let world = World::new();
        world.write("x", b"a file\n");
        let store = world.store();
        let first = take(&store);
        std::fs::remove_file(world.work().join("x")).unwrap();
        world.write("x/child", b"the agent's\n");
        let second = take(&store);
        let whole = backs(&store, &second, &first, &paths(&["x", "x/child"]));

        world.write("x/mine", b"mine\n");
        assert_eq!(
            put_back(&store, &whole),
            [
                (PathBuf::from("x"), FULL_FOLDER.to_owned()),
                (PathBuf::from("x/child"), FULL_FOLDER.to_owned())
            ]
        );
        assert_eq!(world.read("x/child"), b"the agent's\n");
        assert_eq!(world.read("x/mine"), b"mine\n");

        // The one deleted by hand, the other is all that keeps the folder.
        std::fs::remove_file(world.work().join("x/child")).unwrap();
        let to = store.entries(&first).unwrap().remove(Path::new("x"));
        let alone = [Back {
            path: PathBuf::from("x"),
            from: None,
            to,
        }];
        assert_eq!(put_back(&store, &alone).len(), 1);
        std::fs::remove_file(world.work().join("x/mine")).unwrap();
        assert_eq!(put_back(&store, &alone), []);
        assert_eq!(world.read("x"), b"a file\n");
        assert_eq!(beside(&world), Vec::<PathBuf>::new());
    }

    /// What is saved while files are put back is there once they are, by
    /// whoever writes in place or over the name, whichever comes first; the
    /// other files are put back, and nothing is left beside them.
    #[test]
    fn what_is_saved_while_files_are_put_back_is_never_lost() {
        let world = World::new();
        let names: Vec<String> = (0..400).map(|n| format!("f{n:03}")).collect();
        for name in &names {
            world.write(name, b"old\n");
        }
        let store = world.store();
        let first = take(&store);
        for name in &names {
            world.write(name, b"new\n");
        }
        let second = take(&store);
        let all: Vec<PathBuf> = names.iter().map(PathBuf::from).collect();
        let backs = backs(&store, &second, &first, &all);
        let left = std::thread::scope(|scope| {
            // From the last to the first, so that the two meet: some are
            // saved before they are put back, some as they are, some after.
            scope.spawn(|| {
                for (n, name) in names.iter().enumerate().rev() {
                    let held = format!("saved {n}\n");
                    match n % 3 {
                        0 => world.write(name, held.as_bytes()),
                        1 => {
                            world.write(".git/saving", held.as_bytes());
                            let saving = world.work().join(".git/saving");
                            std::fs::rename(saving, world.work().join(name)).unwrap();
                        }
                        _ => {}
                    }
                }
            });
            put_back(&store, &backs)
        });
        for (n, name) in names.iter().enumerate() {
            let held = String::from_utf8(world.read(name)).unwrap();
            if n % 3 == 2 {
                assert_eq!(held, "old\n", "{name}");
            } else {
                assert_eq!(held, format!("saved {n}\n"), "{name}");
            }
        }
        for (path, why) in left {
            assert_eq!(why, MOVED_ON, "{path:?}");
        }
        assert_eq!(beside(&world), Vec::<PathBuf>::new());
    }

    /// Nothing is put over a file that came to stand in its place.
    #[test]
    fn nothing_goes_over_what_was_saved_in_its_place() {
        let world = World::new();
        let at = |path: &str| world.work().join(path);
        world.write("saved", b"mine\n");
        world.write("ready", b"as it was\n");
        symlink("elsewhere", at("ready-link")).unwrap();
        for ready in ["ready", "ready-link"] {
            let why = placed(&at(ready), at("saved"))
                .err()
                .map(|why| why.to_string());
            assert_eq!(why.as_deref(), Some(MOVED_ON), "{ready}");
            assert_eq!(world.read("saved"), b"mine\n");
        }
    }

    /// A program that holds a file open writes to it wherever it is by then: what
    /// it writes to one taken aside, before what replaces that is in its place,
    /// is in the file that comes back.
    #[test]
    fn what_is_written_to_a_file_taken_aside_comes_back_with_it() {
        use std::io::Write;
        let world = World::new();
        let names: Vec<String> = (0..300).map(|n| format!("f{n:03}")).collect();
        for name in &names {
            world.write(name, b"old\n");
        }
        let store = world.store();
        let first = take(&store);
        for name in &names {
            world.write(name, b"new\n");
        }
        let second = take(&store);
        let all: Vec<PathBuf> = names.iter().map(PathBuf::from).collect();
        let backs = backs(&store, &second, &first, &all);
        let at = |path: &str| world.work().join(path);
        let over = std::sync::atomic::AtomicBool::new(false);
        let (left, late) = std::thread::scope(|scope| {
            let open = |name: &String| std::fs::File::options().append(true).open(at(name));
            let held: Vec<_> = names.iter().map(|name| open(name).unwrap()).collect();
            let writer = scope.spawn(|| {
                let mut late = Vec::new();
                for ((n, name), mut file) in names.iter().enumerate().zip(held) {
                    let aside = at(&called("1-2", n, TAKEN));
                    while aside.symlink_metadata().is_err() {
                        let gone = names_of(&file.metadata().unwrap()) == 0;
                        if gone || over.load(std::sync::atomic::Ordering::Relaxed) {
                            break;
                        }
                    }
                    file.write_all(b"late\n").unwrap();
                    // Nothing in its place yet: it was not too late.
                    if at(name).symlink_metadata().is_err() {
                        late.push(name.clone());
                    }
                }
                late
            });
            let left = put_back(&store, &backs);
            over.store(true, std::sync::atomic::Ordering::Relaxed);
            (left, writer.join().unwrap())
        });
        for name in late {
            assert_eq!(world.read(&name), b"new\nlate\n", "{name}");
            let left = left.iter().find(|(path, _)| *path == Path::new(&name));
            assert_eq!(left.map(|(_, why)| why.as_str()), Some(MOVED_ON), "{name}");
        }
    }

    /// A file that holds something else by now is left as it is, even one
    /// of the same length that says it was written when the last one was.
    #[test]
    fn a_file_that_holds_something_else_by_now_is_left() {
        let world = World::new();
        world.write("a.txt", b"one\n");
        world.write("run.sh", b"#!/bin/sh\n");
        let store = world.store();
        let first = take(&store);
        world.write("a.txt", b"two\n");
        world.chmod("run.sh", 0o755);
        let second = take(&store);
        let at = world.work().join("a.txt");
        let written = at.metadata().unwrap().modified().unwrap();
        world.write("a.txt", b"mio\n");
        let file = std::fs::File::options().write(true).open(&at).unwrap();
        file.set_modified(written).unwrap();
        world.chmod("run.sh", 0o644);
        let back = backs(&store, &second, &first, &paths(&["a.txt", "run.sh"]));
        assert_eq!(
            put_back(&store, &back),
            [
                (PathBuf::from("a.txt"), MOVED_ON.to_owned()),
                (PathBuf::from("run.sh"), MOVED_ON.to_owned())
            ]
        );
        assert_eq!(world.read("a.txt"), b"mio\n");
        assert_eq!(world.mode("run.sh"), 0o644);
        assert_eq!(beside(&world), Vec::<PathBuf>::new());
    }

    /// Where a step fails once a file is in its place, what was there comes
    /// back, and ⚠ what somebody saved in that place meanwhile stays.
    #[test]
    fn a_step_that_fails_is_undone_but_for_what_was_saved_meanwhile() {
        let world = World::new();
        for path in ["a", "b", "c", "ready-a", "ready-b", "ready-c"] {
            world.write(path, b"new\n");
        }
        let at = |path: &str| world.work().join(path);
        let mut did = Vec::new();
        for path in ["a", "b", "c"] {
            let aside = at(&format!("{path}-was"));
            std::fs::rename(at(path), &aside).unwrap();
            did.push(Did::Took {
                at: at(path),
                stamp: Stamp::of(&aside).unwrap(),
                aside,
            });
            let ready = at(&format!("ready-{path}"));
            did.push(placed(&ready, at(path)).unwrap());
        }
        world.write("b", b"mine\n");
        // One saved in its place, and one written to where it was taken.
        world.write("c", b"mine\n");
        world.write("c-was", b"mine too\n");
        let why = format!("{:#}", reverted(did, anyhow!("why")));
        assert_eq!(why, "why; what was there is kept beside it as c-was");
        assert_eq!(world.read("a"), b"new\n");
        for path in ["b", "c"] {
            assert_eq!(world.read(path), b"mine\n");
        }
        assert_eq!(world.read("c-was"), b"mine too\n");
        // What was there was checked, so that the store holds it: gone.
        assert!(!at("a-was").exists() && !at("b-was").exists());
    }

    /// A file with another name stays the one file both names lead to.
    #[test]
    fn a_file_with_another_name_is_left() {
        let world = World::new();
        world.write("a.txt", b"one\n");
        std::fs::hard_link(world.work().join("a.txt"), world.0.join("other")).unwrap();
        let store = world.store();
        let first = take(&store);
        world.write("a.txt", b"two\n");
        let second = take(&store);
        let back = backs(&store, &second, &first, &paths(&["a.txt"]));
        assert_eq!(
            put_back(&store, &back),
            [(PathBuf::from("a.txt"), LINKED.to_owned())]
        );
        assert_eq!(world.read("a.txt"), b"two\n");
        assert_eq!(std::fs::read(world.0.join("other")).unwrap(), b"two\n");
    }

    /// Nothing is put back in a repository of its own that came to be here,
    /// whichever way it is one.
    #[test]
    fn nothing_is_put_back_in_a_repository_made_here_since() {
        for link in [false, true] {
            let world = World::new();
            world.write("sub/note", b"one\n");
            world.write("sub/gone", b"one\n");
            let store = world.store();
            let first = take(&store);
            world.write("sub/note", b"two\n");
            std::fs::remove_file(world.work().join("sub/gone")).unwrap();
            let second = take(&store);
            if link {
                // As a submodule's folder names where its repository is.
                world.write("sub/.git", b"gitdir: ../elsewhere\n");
            } else {
                world.git(&["init", "--quiet", "sub"]);
            }
            let back = backs(&store, &second, &first, &paths(&["sub/gone", "sub/note"]));
            assert_eq!(
                put_back(&store, &back),
                [
                    (PathBuf::from("sub/gone"), NESTED.to_owned()),
                    (PathBuf::from("sub/note"), NESTED.to_owned())
                ]
            );
            assert_eq!(world.read("sub/note"), b"two\n");
            assert!(!world.work().join("sub/gone").exists());
        }
    }

    /// A folder left empty is deleted only if it was made since the time
    /// given: one that was there before stays, and so does each where that
    /// is not known.
    #[test]
    fn a_folder_that_was_there_before_stays() {
        let world = World::new();
        std::fs::create_dir(world.work().join("before")).unwrap();
        let store = world.store();
        let first = take(&store);
        // The clock files are dated by ticks more coarsely than this one.
        std::thread::sleep(std::time::Duration::from_millis(30));
        let since = SystemTime::now();
        std::thread::sleep(std::time::Duration::from_millis(30));
        let names = ["before/a", "before/made/b", "made/deep/c"];
        let make = || {
            for path in names {
                world.write(path, b"new\n");
            }
        };
        make();
        let second = take(&store);
        let there = |path: &str| world.work().join(path).is_dir();
        let made = world.work().join("made").metadata().unwrap().created();
        let back = backs(&store, &second, &first, &paths(&names));
        let put = |since: Option<SystemTime>| {
            let way = Way {
                token: "1-2",
                since,
                notes: &Notes::default(),
                renamed: &[],
            };
            store.put_back(&back, &way)
        };
        assert_eq!(put(None), []);
        assert!(there("before/made") && there("made/deep"));
        make();
        assert_eq!(put(Some(since)), []);
        assert!(there("before"));
        // Where a file system does not say when a folder was made, it stays.
        assert_eq!(there("before/made"), made.is_err());
        assert_eq!(there("made"), made.is_err());
    }

    /// What was there that no snapshot holds is known by the notes kept with
    /// one: each file and folder Git ignores, and a repository inside; and a
    /// file only its owner may read is made again as one.
    #[test]
    fn what_no_snapshot_holds_is_kept_in_its_notes() {
        let world = World::new();
        world.write(".gitignore", b"*.log\nout/\nhalf/*\n!half/kept\n");
        for path in ["a.log", "out/deep/x", "half/one", "half/kept", "sub/x.log"] {
            world.write(path, b"x\n");
        }
        world.write("nested/x", b"x\n");
        world.git(&["init", "--quiet", "nested"]);
        world.write("secret.txt", b"secret\n");
        world.chmod("secret.txt", 0o600);
        let store = world.store();
        let (first, notes) = store.take(&mut || ()).unwrap();
        let name = store.keep(&notes).unwrap();
        // Read again by a chat reopened.
        let notes = world.store().notes(&name).unwrap();
        for path in ["a.log", "out/new", "half/one", "nested/new", "sub/x.log"] {
            assert!(notes.passed(Path::new(path)), "{path}");
        }
        for path in ["b.txt", "half/kept", "half/new", "sub/new", "secret.txt"] {
            assert!(!notes.passed(Path::new(path)), "{path}");
        }
        assert!(store.notes("HEAD").is_err());

        std::fs::remove_file(world.work().join("secret.txt")).unwrap();
        let second = take(&store);
        let back = backs(&store, &second, &first, &paths(&["secret.txt"]));
        let way = Way {
            token: "1-2",
            since: None,
            notes: &notes,
            renamed: &[],
        };
        assert_eq!(store.put_back(&back, &way), []);
        assert_eq!(world.read("secret.txt"), b"secret\n");
        assert_eq!(world.mode("secret.txt"), 0o600);
    }

    /// What only its owner could open does not come back for others to read, a
    /// folder no more than a file, however open what stands there by now is. ⚠ Nor
    /// is one that was closed since opened again.
    #[test]
    fn what_was_private_comes_back_private() {
        let world = World::new();
        let files = [
            ("gone.txt", 0o600),
            ("key.txt", 0o600),
            ("kept.txt", 0o444),
            ("open.txt", 0o644),
            ("private/a.txt", 0o644),
            ("private/deep/b.txt", 0o644),
            ("shut.txt", 0o640),
            ("tool", 0o700),
        ];
        for (path, mode) in files {
            world.write(path, b"one\n");
            world.chmod(path, mode);
        }
        world.chmod("private/deep", 0o750);
        world.chmod("private", 0o700);
        let store = world.store();
        let (first, notes) = store.take(&mut || ()).unwrap();
        let notes = store.notes(&store.keep(&notes).unwrap()).unwrap();
        for (path, mode) in [
            ("key.txt", 0o644),
            ("kept.txt", 0o644),
            ("open.txt", 0o600),
            ("shut.txt", 0o600),
            ("tool", 0o755),
        ] {
            // As one written anew and put in its place is.
            std::fs::remove_file(world.work().join(path)).unwrap();
            world.write(path, b"two\n");
            world.chmod(path, mode);
        }
        std::fs::remove_file(world.work().join("gone.txt")).unwrap();
        std::fs::remove_dir_all(world.work().join("private")).unwrap();
        let second = take(&store);
        let names = files.map(|(path, _)| path);
        let back = backs(&store, &second, &first, &paths(&names));
        let way = Way {
            token: "1-2",
            since: None,
            notes: &notes,
            renamed: &[],
        };
        assert_eq!(store.put_back(&back, &way), []);
        let modes = names.map(|path| (path, world.mode(path)));
        assert_eq!(
            modes,
            [
                ("gone.txt", 0o600),
                ("key.txt", 0o600),
                ("kept.txt", 0o444),
                ("open.txt", 0o600),
                ("private/a.txt", 0o644),
                ("private/deep/b.txt", 0o644),
                ("shut.txt", 0o600),
                ("tool", 0o700),
            ]
        );
        assert_eq!(world.mode("private"), 0o700);
        assert_eq!(world.mode("private/deep"), 0o750);
    }

    /// What waits to go back is its owner's alone, whoever is to open it in its
    /// place: the folder it is for can be closed to others, and the one it waits
    /// in open.
    #[test]
    fn what_waits_to_go_back_is_its_owners_alone() {
        let world = World::new();
        world.write("new", b"one\n");
        world.write("run", b"#!/bin/sh\n");
        world.chmod("run", 0o755);
        let store = world.store();
        let first = take(&store);
        let entries = store.entries(&first).unwrap();
        for (name, known) in [("new", None), ("run", Some(0o755))] {
            let [ready, place] = ["ready", "place"].map(|name| world.work().join(name));
            let held = &entries[Path::new(name)];
            let opens = fill(&ready, held, known, &mut store.blobs()).unwrap();
            assert_eq!(opens, Some(world.mode(name)));
            assert_eq!(world.mode("ready"), 0o600);
            std::fs::hard_link(&ready, &place).unwrap();
            open_to(&ready, opens.unwrap()).unwrap();
            assert_eq!(world.mode("place"), world.mode(name));
            assert!(!ready.exists());
            std::fs::remove_file(place).unwrap();
        }
    }

    /// A putting back that was cut short is tidied up: a file it had taken
    /// away goes back where nothing took its place, one whose place was
    /// taken is not kept twice, and one that nothing else holds is kept, and
    /// named.
    #[test]
    fn a_putting_back_cut_short_is_tidied_up() {
        let world = World::new();
        let names = ["a", "c", "d/b", "d/e", "f"];
        for path in names {
            world.write(path, b"one\n");
        }
        let store = world.store();
        let first = take(&store);
        for path in names {
            world.write(path, b"two\n");
        }
        let second = take(&store);
        let back = backs(&store, &second, &first, &paths(&names));
        // Takes the `index`th away, with what replaces it beside it.
        let away = |index: usize| {
            let at = world.work().join(names[index]);
            let folder = at.parent().unwrap();
            let aside = folder.join(called("1-2", index, TAKEN));
            std::fs::rename(&at, &aside).unwrap();
            let ready = folder.join(called("1-2", index, ""));
            std::fs::write(&ready, "one\n").unwrap();
            (at, aside, ready)
        };
        // Cut short before the one that replaces it was in its place.
        away(0);
        // Cut short before what was there was deleted.
        let (at, _, ready) = away(1);
        std::fs::hard_link(ready, at).unwrap();
        // The same, and whoever had the old one open wrote to it.
        let (at, aside, ready) = away(2);
        std::fs::rename(ready, at).unwrap();
        std::fs::write(&aside, "mine\n").unwrap();
        // Cut short as it was given back, the name it had meanwhile still there.
        let (at, twice, _) = away(4);
        std::fs::hard_link(twice, at).unwrap();

        // Another's names are not touched.
        for other in ["1-3", "../1-2"] {
            assert_eq!(
                tidy(&world.work(), &back, other, &Notes::default()),
                Vec::<PathBuf>::new()
            );
        }
        assert_eq!(beside(&world).len(), 7);
        let kept = tidy(&world.work(), &back, "1-2", &Notes::default());
        assert_eq!(kept, [Path::new("d").join(called("1-2", 2, TAKEN))]);
        for (path, held) in names
            .into_iter()
            .zip([b"two\n", b"one\n", b"one\n", b"two\n", b"two\n"])
        {
            assert_eq!(world.read(path), held, "{path}");
        }
        assert_eq!(std::fs::read(&aside).unwrap(), b"mine\n");
        assert_eq!(beside(&world), [aside]);
    }

    /// One cut short once a folder had been cleared, for the file that was there
    /// before it, has that folder back with what was in it.
    #[test]
    fn a_folder_cleared_for_a_file_is_back_when_that_was_cut_short() {
        let world = World::new();
        world.write("x", b"one\n");
        let store = world.store();
        let first = take(&store);
        std::fs::remove_file(world.work().join("x")).unwrap();
        world.write("x/deep/a", b"two\n");
        let second = take(&store);
        let back = backs(&store, &second, &first, &paths(&["x", "x/deep/a"]));
        let aside = world.work().join(called("1-2", 1, TAKEN));
        std::fs::rename(world.work().join("x/deep/a"), aside).unwrap();
        std::fs::remove_dir_all(world.work().join("x")).unwrap();
        let kept = tidy(&world.work(), &back, "1-2", &Notes::default());
        assert_eq!(kept, Vec::<PathBuf>::new());
        assert_eq!(world.read("x/deep/a"), b"two\n");
        assert_eq!(beside(&world), Vec::<PathBuf>::new());
    }

    /// A file the snapshot taken before putting back does not hold is left
    /// as it is, whether it would be written over or deleted: what was
    /// there could not be had back.
    #[test]
    fn a_file_no_snapshot_holds_now_is_neither_written_over_nor_deleted() {
        let world = World::new();
        world.write("kept.txt", b"kept\n");
        world.write("later.txt", b"first\n");
        let store = world.store();
        let first = take(&store);
        world.write("kept.txt", b"changed\n");
        world.write("later.txt", b"changed\n");
        world.write("made.txt", b"made\n");
        let second = take(&store);
        // Git is told to pass two of them over: no snapshot from here on holds them.
        world.write(".gitignore", b"later.txt\nmade.txt\n");
        world.write("later.txt", b"the person's, since\n");
        world.write("made.txt", b"the person's too\n");
        let now = take(&store);
        assert_eq!(held(&store, &now), [".gitignore", "kept.txt"]);

        let back: Vec<PathBuf> = store
            .changes(&first, &second)
            .unwrap()
            .into_iter()
            .map(|change| change.path)
            .collect();
        assert_eq!(back, paths(&["kept.txt", "later.txt", "made.txt"]));
        // As the snapshot just taken has them: nothing is known to be there.
        let back = backs(&store, &now, &first, &back);
        let foretold: Vec<Option<String>> = back
            .iter()
            .map(|back| store.obstacle(back, std::slice::from_ref(back)))
            .collect();
        let why = "no snapshot holds what is there now".to_owned();
        assert_eq!(foretold, [None, Some(why.clone()), Some(why.clone())]);
        assert_eq!(
            put_back(&store, &back),
            [
                (PathBuf::from("later.txt"), why.clone()),
                (PathBuf::from("made.txt"), why)
            ]
        );
        assert_eq!(world.read("kept.txt"), b"kept\n");
        assert_eq!(world.read("later.txt"), b"the person's, since\n");
        assert_eq!(world.read("made.txt"), b"the person's too\n");
    }

    /// Of the two names of a renamed file the one that is to be there again goes
    /// first, wherever it stands among the others, and the other not without it:
    /// what the file held is always somewhere.
    #[test]
    fn a_renamed_file_goes_only_once_its_old_name_is_back() {
        for (was, is) in [("shut/a.txt", "b.txt"), ("shut/a.txt", "a.txt")] {
            let world = World::new();
            world.write(was, b"words\n");
            world.write("shut/stays.txt", b"stays\n");
            let store = world.store();
            let first = take(&store);
            std::fs::remove_file(world.work().join(was)).unwrap();
            world.write(is, b"other words\n");
            let second = take(&store);

            let names = [was, is].map(PathBuf::from);
            let renamed = [(names[0].clone(), names[1].clone())];
            let way = Way {
                token: "1-2",
                since: None,
                notes: &Notes::default(),
                renamed: &renamed,
            };
            let back = backs(&store, &second, &first, &names);
            let there = || {
                names
                    .each_ref()
                    .map(|name| world.work().join(name).exists())
            };
            // Nothing can come back into a folder that is shut.
            world.chmod("shut", 0o555);
            let left = store.put_back(&back, &way);
            world.chmod("shut", 0o755);
            let why = left.iter().find(|(path, _)| *path == names[1]);
            assert_eq!(
                why.map(|(_, why)| why.as_str()),
                Some("it goes with shut/a.txt, which stays"),
                "{left:?}"
            );
            assert_eq!(left.len(), 2, "{left:?}");
            assert_eq!(there(), [false, true]);

            assert_eq!(store.put_back(&back, &way), []);
            assert_eq!(there(), [true, false]);
            // And as that is taken back.
            let again = backs(&store, &first, &second, &names);
            assert_eq!(store.put_back(&again, &way), []);
            assert_eq!(there(), [false, true]);
            assert_eq!(world.read(is), b"other words\n");
        }
    }

    /// What a file held is somewhere all the while: one goes only once what it
    /// held is back where it was, by whatever name, and not where that place is
    /// taken, or nothing could be put there again. One no other is to hold goes.
    #[test]
    fn what_a_file_held_is_never_nowhere() {
        let turned = |one_name: bool, taken: bool| {
            let world = World::new();
            world.write("b.txt", b"moved\n");
            world.write("d.txt", b"over\n");
            world.write("c.txt", b"was here\n");
            let store = world.store();
            let first = take(&store);
            let from = |path: &str| world.work().join(path);
            std::fs::rename(from("b.txt"), from("a.txt")).unwrap();
            std::fs::rename(from("d.txt"), from("c.txt")).unwrap();
            world.write("made.txt", b"made\n");
            let second = take(&store);
            if taken {
                world.write("b.txt/mine", b"mine\n");
                world.write("d.txt/mine", b"mine\n");
            }
            let names = ["a.txt", "b.txt", "c.txt", "d.txt", "made.txt"];
            let back = backs(&store, &second, &first, &paths(&names));
            ONE_NAME.set(one_name);
            let left = put_back(&store, &back);
            ONE_NAME.set(false);
            let read = |path: &str| std::fs::read(world.work().join(path)).ok();
            let held = names.map(|name| read(name).map(|held| String::from_utf8(held).unwrap()));
            assert_eq!(beside(&world), Vec::<PathBuf>::new());
            let left = left.into_iter().map(|(path, why)| {
                let path = path.to_str().unwrap().to_owned();
                (
                    path,
                    why.split_once(':')
                        .map_or(why.clone(), |(why, _)| why.to_owned()),
                )
            });
            (
                left.collect::<Vec<_>>(),
                held.map(Option::unwrap_or_default),
            )
        };
        let says = |left: &[(&str, &str)]| -> Vec<(String, String)> {
            let owned = |(path, why): &(&str, &str)| ((*path).to_owned(), (*why).to_owned());
            left.iter().map(owned).collect()
        };
        assert_eq!(
            turned(false, false),
            (
                says(&[]),
                ["", "moved\n", "was here\n", "over\n", ""].map(str::to_owned)
            )
        );
        let full = "a folder with other files in it is there now";
        let stays = [
            ("a.txt", "it goes with b.txt, which stays"),
            ("b.txt", full),
            ("c.txt", "it goes with d.txt, which stays"),
            ("d.txt", full),
        ];
        assert_eq!(
            turned(false, true),
            (
                says(&stays),
                ["moved\n", "", "over\n", "", ""].map(str::to_owned)
            )
        );
        let risk = "nothing can be put there without the risk of writing over a file";
        let stays = [
            ("a.txt", "it goes with b.txt, which stays"),
            ("b.txt", risk),
            ("c.txt", "it goes with d.txt, which stays"),
            ("d.txt", risk),
            ("made.txt", "once deleted it could not be put there again"),
        ];
        assert_eq!(
            turned(true, false),
            (
                says(&stays),
                ["moved\n", "", "over\n", "", "made\n"].map(str::to_owned)
            )
        );
    }

    /// Cut short, a putting back may leave what one file held in none of them,
    /// though another is to hold it: which one is told, whoever may run it, and
    /// nothing is where that is back, or was only what the turn wrote.
    #[test]
    fn a_file_that_is_to_hold_what_none_does_now_is_told() {
        let world = World::new();
        world.write("a.txt", b"one\n");
        world.write("b.txt", b"two\n");
        let store = world.store();
        let first = take(&store);
        world.write("a.txt", b"two\n");
        world.write("b.txt", b"one\n");
        world.chmod("b.txt", 0o755);
        world.write("made.txt", b"made\n");
        let second = take(&store);
        let back = backs(
            &store,
            &second,
            &first,
            &paths(&["a.txt", "b.txt", "made.txt"]),
        );
        let lost = || nowhere(&world.work(), &back);
        assert_eq!(lost(), Vec::<&Path>::new());
        std::fs::remove_file(world.work().join("made.txt")).unwrap();
        assert_eq!(lost(), Vec::<&Path>::new());
        world.write("a.txt", b"one\n");
        assert_eq!(lost(), [Path::new("b.txt")]);
        world.write("b.txt", b"two\n");
        assert_eq!(lost(), Vec::<&Path>::new());
    }
}
