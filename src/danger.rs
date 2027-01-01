//! Commands that can destroy work: what they delete or overwrite, no other
//! command brings back. The common ones are known by their names, wherever a
//! shell would come to them. ⚠ That is no list of all: a script, or a program
//! that is not here, can do as much, and is asked about as any command is.

pub(crate) mod shell;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::acp::event::{Call, Danger, Kind};
use crate::text::{is_one_of, on_one_line};
use shell::{DEEPEST, WORDS, begins, led, name, read};

const FILES: &str = "delete files";
const WORK: &str = "throw away changes or commits";
const DISK: &str = "overwrite a disk, or a file whole";
const DATA: &str = "delete data";
const OUTSIDE: &str = "delete what runs or is kept outside this folder";

/// Programs that can, by the words that have them do so: `*` stands for any
/// end of a word, and none for whatever they are told. All in small letters.
const PROGRAMS: &[(&[&str], &[&str], &str)] = &[
    (
        &[
            "rm",
            "unlink",
            "shred",
            "srm",
            "truncate",
            "rimraf",
            "del",
            "erase",
            "rd",
            "remove-item",
            "clear-content",
        ],
        &[],
        FILES,
    ),
    (&["rmdir"], &["/s", "-r*"], FILES),
    (&["rsync"], &["--del*", "--remove-source-files"], FILES),
    (&["dd"], &["of=*"], DISK),
    (
        &[
            "mkfs*",
            "mke2fs",
            "wipefs",
            "blkdiscard",
            "fdisk",
            "sfdisk",
            "gdisk",
            "sgdisk",
            "parted",
            "format-volume",
            "clear-disk",
        ],
        &[],
        DISK,
    ),
    (&["diskutil"], &["erase*", "partitiondisk"], DISK),
    (&["cryptsetup"], &["luksformat", "erase"], DISK),
    (&["zfs", "zpool", "btrfs"], &["destroy", "delete"], DISK),
    (&["lvremove", "vgremove", "pvremove"], &[], DISK),
    (&["dropdb"], &[], DATA),
    (&["mysqladmin"], &["drop"], DATA),
    (&["redis-cli"], &["flush*", "del", "unlink"], DATA),
    (&["crontab"], &["-r"], DATA),
    (
        &["rails", "rake", "artisan", "sequelize*", "knex"],
        &[
            "db:drop*",
            "db:reset",
            "db:wipe",
            "db:migrate:reset",
            "migrate:fresh",
            "migrate:reset",
            "migrate:refresh",
        ],
        DATA,
    ),
    (
        &["prisma"],
        &["reset", "--force-reset", "--accept-data-loss"],
        DATA,
    ),
    (&["sqlx", "diesel", "dotnet"], &["drop", "reset"], DATA),
    (&["manage.py", "django-admin"], &["flush"], DATA),
    (
        &["docker", "podman", "nerdctl", "docker-compose"],
        &["rm", "rmi", "prune", "--volumes"],
        OUTSIDE,
    ),
    (
        &["curl", "http", "https", "xh"],
        &["delete", "-xdelete", "--request=delete"],
        OUTSIDE,
    ),
    (&["npm", "pnpm", "yarn"], &["unpublish"], OUTSIDE),
    (&["kubectl", "oc", "gh", "glab"], &["delete"], OUTSIDE),
    (&["helm"], &["uninstall", "delete"], OUTSIDE),
    (
        &[
            "terraform",
            "tofu",
            "terragrunt",
            "pulumi",
            "vagrant",
            "cdk",
        ],
        &[
            "destroy",
            "-destroy",
            "--destroy",
            "-auto-approve",
            "--auto-approve",
            "delete",
            "rm",
        ],
        OUTSIDE,
    ),
    (
        &["aws"],
        &["rm", "rb", "delete*", "terminate-*", "purge-*", "--delete"],
        OUTSIDE,
    ),
    (
        &[
            "gcloud", "gsutil", "bq", "az", "doctl", "heroku", "fly", "flyctl", "vercel",
            "netlify", "firebase", "wrangler", "supabase", "railway", "rclone", "s3cmd",
        ],
        &[
            "delete*",
            "destroy",
            "rm",
            "rb",
            "del",
            "remove",
            "purge",
            "sync",
            "apps:destroy",
            "pg:reset",
            "reset",
        ],
        OUTSIDE,
    ),
];

/// Programs that run what they are given as a text, or in a file, and what in
/// the first deletes files.
const RUNTIMES: &[&str] = &[
    "python",
    "node",
    "deno",
    "bun",
    "ruby",
    "perl",
    "php",
    "osascript",
];
const CALLS: &[&str] = &[
    "rmtree(",
    "remove_tree(",
    "os.remove",
    "deno.remove",
    "rmdir(",
    "unlink",
    "rmsync(",
    "rmdirsync(",
    "fs.rm(",
    "fileutils.rm",
];

/// Programs that ask a database for what they are given as a text, and what in
/// it deletes something.
const DATABASES: &[&str] = &[
    "psql",
    "mysql",
    "mariadb",
    "sqlite",
    "sqlcmd",
    "duckdb",
    "cockroach",
    "clickhouse",
    "clickhouse-client",
    "snowsql",
    "bq",
    "mongosh",
    "mongo",
];
const QUERIES: &[&str] = &[
    "drop ",
    "truncate ",
    "delete from",
    "dropdatabase(",
    ".drop(",
    "deletemany(",
    "deleteone(",
];

/// What `call` can destroy, seen from `cwd`, where it is known to: by the
/// command it runs, or as its agent says that it deletes something.
pub(crate) fn of(call: &Call, cwd: &Path) -> Option<Danger> {
    let deletes = || (call.kind == Kind::Delete).then_some(FILES);
    let folder = runs_in(call, cwd);
    Some(Danger {
        can: by_command(call, &folder, &|_, _| true).or_else(deletes)?,
        folder: on_one_line(&folder.to_string_lossy()),
    })
}

/// A wrapper can change, but each destructive command must still run in
/// the folder it was approved for. An omitted folder inherits the request's.
pub(crate) fn beyond(call: &Call, allowed: &Call, cwd: &Path) -> Option<&'static str> {
    let approved = runs_in(allowed, cwd);
    let folder = directory(call).map_or_else(|| approved.clone(), |path| cwd.join(path));
    if call.kind == Kind::Delete && allowed.kind == Kind::Delete {
        // A provider can reword the title or add a location for the very
        // path it asked about. Keep checking titles when they are the target.
        let path = allowed
            .input
            .as_ref()
            .and_then(|input| input["path"].as_str())
            .filter(|path| !path.is_empty());
        let repeated = path.is_some_and(|path| {
            allowed.locations.is_empty()
                && call.locations.len() == 1
                && folder.join(&call.locations[0].path) == approved.join(path)
        });
        let same = folder == approved
            && call.input == allowed.input
            && (call.locations == allowed.locations || repeated)
            && (path.is_some() || !allowed.locations.is_empty() || call.title == allowed.title);
        return (!same).then_some(FILES);
    }
    let read = RefCell::new(HashMap::new());
    by_command(allowed, &approved, &|folder, words| {
        *read
            .borrow_mut()
            .entry((folder.to_owned(), words.to_vec()))
            .or_insert(0_usize) += 1;
        false
    });
    let by_a_tool = || call.kind == Kind::Delete && call.command().is_none();
    by_command(call, &folder, &|folder, words| {
        let mut read = read.borrow_mut();
        let Some(count) = read.get_mut(&(folder.to_owned(), words.to_vec())) else {
            return true;
        };
        if *count == 0 {
            return true;
        }
        *count -= 1;
        false
    })
    .or_else(|| by_a_tool().then_some(FILES))
}

/// What the command that `call` runs can destroy, seen from `cwd`, by the first
/// that `counts` of those in it. ⚠ An agent may name it in the title alone, or
/// under a name of its own.
fn by_command(call: &Call, folder: &Path, counts: &Counts<'_>) -> Option<&'static str> {
    if let Some(command) = call.command() {
        return can(&command, folder, counts);
    }
    if call.kind != Kind::Execute {
        return None;
    }
    let fields = call.input.as_ref().and_then(Value::as_object);
    let texts = fields.into_iter().flat_map(|fields| fields.values());
    let texts = texts.filter_map(Value::as_str);
    let title = call.line();
    let mut lines = title.as_deref().into_iter().chain(texts);
    lines.find_map(|line| can(line, folder, counts))
}

/// The folder that `call` says it runs in, or `cwd`.
fn runs_in(call: &Call, cwd: &Path) -> PathBuf {
    directory(call).map_or_else(|| cwd.to_owned(), |path| cwd.join(path))
}

fn directory(call: &Call) -> Option<&str> {
    let fields = call.input.as_ref().and_then(Value::as_object);
    let known = ["cwd", "workdir", "workingdirectory", "workingdir"];
    fields.and_then(|fields| {
        let mut said = fields.iter().filter(|(name, _)| is_one_of(name, &known));
        said.find_map(|(_, folder)| folder.as_str().filter(|folder| !folder.is_empty()))
    })
}

/// Whether a command that can destroy something, by its words, is looked for.
type Counts<'c> = dyn Fn(&Path, &[String]) -> bool + 'c;

/// What `line`, run in `folder`, can destroy, as a shell would read it, by the
/// first that `counts` of the commands in it.
fn can(line: &str, folder: &Path, counts: &Counts<'_>) -> Option<&'static str> {
    let whole = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let whole = whole.to_lowercase();
    // ⚠ Looked for once: a line can start thousands of programs.
    let says = |texts: &[&str]| texts.iter().any(|text| whole.contains(text));
    let line_of = Line {
        calls: says(CALLS),
        queries: says(QUERIES),
        folder,
        counts,
    };
    line_of.by(&read(line, 0), folder, 0)
}

/// The directory named by a wrapper before its command.
fn chdir<'a>(rest: &'a [String], short: &str) -> Option<&'a str> {
    let mut args = rest.iter();
    while let Some(arg) = args.next() {
        if arg == short || arg == "--chdir" {
            return args.next().map(String::as_str);
        }
        if let Some(path) = arg
            .strip_prefix(short)
            .or_else(|| arg.strip_prefix("--chdir="))
        {
            return Some(path);
        }
        if !arg.starts_with('-') || arg == "--" {
            break;
        }
    }
    None
}

/// A line of commands, by what stands anywhere in it.
struct Line<'l> {
    /// What deletes files, given to a program that runs a text.
    calls: bool,
    /// What deletes data, given to one that asks a database.
    queries: bool,
    /// The folder that it runs in.
    folder: &'l Path,
    counts: &'l Counts<'l>,
}

impl Line<'_> {
    /// What one of `commands` can destroy, `deep` commands in others down, the
    /// first of them run in `folder`.
    fn by(&self, commands: &[Vec<String>], folder: &Path, deep: usize) -> Option<&'static str> {
        let mut folder = folder.to_owned();
        commands.iter().find_map(|words| {
            let words = led(words);
            let (program, rest) = words.split_first()?;
            if let Some(can) = self.alone(words, &folder) {
                return Some(can);
            }
            let program = name(program);
            if matches!(program.as_str(), "cd" | "pushd" | "popd") {
                let to = rest
                    .iter()
                    .find(|word| !word.starts_with('-') || *word == "-");
                // HOME, OLDPWD and the directory stack belong to the shell.
                // Give unknown destinations distinct keys outside the path space.
                match (program.as_str(), to.map(String::as_str)) {
                    ("cd", None) => folder.push("\0HOME"),
                    ("cd", Some("-")) => folder.push("\0OLDPWD"),
                    ("popd", _) | ("pushd", None) => folder.push("\0STACK"),
                    (_, Some(path)) => folder.push(path),
                    _ => {}
                }
                return None;
            }
            if deep == DEEPEST {
                return None;
            }
            if program == "find" || program == "fd" {
                return self.found(words, &folder, deep);
            }
            // What one that runs a text is given as one is no line of a shell's.
            if RUNTIMES.contains(&program.as_str()) {
                let mut starts = 0..rest.len().min(WORDS);
                return starts.find_map(|at| self.alone(&rest[at..], &folder));
            }
            // A wrapper's working directory applies only to its child.
            let scoped = match program.as_str() {
                "env" => chdir(rest, "-C"),
                "sudo" => chdir(rest, "-D"),
                _ => None,
            }
            .map(|path| folder.join(path));
            let folder = scoped.as_deref().unwrap_or(&folder);
            // Wherever among its options the other begins.
            begins(&program, rest).into_iter().find_map(|words| {
                let word = words.first()?;
                if word.contains(char::is_whitespace) {
                    return self.by(&read(word, deep + 1), folder, deep + 1);
                }
                self.alone(words, folder)
            })
        })
    }

    /// What the program that `words` begin with can destroy itself, given the
    /// others, in `folder`.
    fn alone(&self, words: &[String], folder: &Path) -> Option<&'static str> {
        let can = self.known(words, folder)?;
        (self.counts)(folder, words).then_some(can)
    }

    fn known(&self, words: &[String], folder: &Path) -> Option<&'static str> {
        let (program, rest) = words.split_first()?;
        let program = &*name(program);
        let is = |word: &str, known: &str| match known.strip_suffix('*') {
            Some(start) => word.starts_with(start),
            None => word == known,
        };
        let its = |(programs, words, _): &&(&[&str], &[&str], &str)| {
            programs.iter().any(|known| is(program, known))
                && (words.is_empty()
                    || rest.iter().any(|word| {
                        let word = word.to_lowercase();
                        words.iter().any(|known| is(&word, known))
                    }))
        };
        if let Some((_, _, can)) = PROGRAMS.iter().find(its) {
            return Some(can);
        }
        // Its volumes go with what it takes down.
        let told = |known: &str| rest.iter().any(|word| word == known);
        if program.starts_with("docker") && told("down") && told("-v") {
            return Some(OUTSIDE);
        }
        if program == "git" && git(rest, &[self.folder, folder]) {
            return Some(WORK);
        }
        if self.queries && DATABASES.contains(&program) {
            return Some(DATA);
        }
        (self.calls && RUNTIMES.contains(&program)).then_some(FILES)
    }

    /// What `find`, as `words` have it, can destroy: by itself, or by what it
    /// starts for each file.
    fn found(&self, words: &[String], folder: &Path, deep: usize) -> Option<&'static str> {
        let starts = |word: &String| {
            let known = [
                "-exec",
                "-execdir",
                "-ok",
                "-okdir",
                "-x",
                "-X",
                "--exec",
                "--exec-batch",
            ];
            known.contains(&word.as_str())
        };
        if words.iter().any(|word| word == "-delete") && (self.counts)(folder, words) {
            return Some(FILES);
        }
        let started: Vec<Vec<String>> = words.split(starts).skip(1).map(<[_]>::to_vec).collect();
        self.by(&started, folder, deep + 1)
    }
}

/// Whether Git, told `words` in one of the folders `places`, can throw away what
/// is not committed, or commits that nothing else names.
fn git(words: &[String], places: &[&Path]) -> bool {
    let mut words = words.iter().map(String::as_str);
    let mut places: Vec<PathBuf> = places.iter().map(|&place| place.to_owned()).collect();
    let verb = loop {
        match words.next() {
            Some(option @ ("-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace")) => {
                let value = words.next();
                if option == "-C" {
                    places.iter_mut().for_each(|place| place.extend(value));
                }
            }
            Some(option) if option.starts_with('-') => {}
            Some(verb) => break verb,
            None => return false,
        }
    };
    let rest: Vec<&str> = words.collect();
    let long = |known: &str| rest.iter().any(|word| word.starts_with(known));
    let short = |letter: char| {
        let mut short = rest
            .iter()
            .filter(|word| word.starts_with('-') && !word.starts_with("--"));
        short.any(|word| word.contains(letter))
    };
    let forced = || short('f') || long("--force");
    let deletes = || short('d') || long("--delete");
    let named = || rest.iter().filter(|word| !word.starts_with('-'));
    let first = rest.first().copied().unwrap_or_default();
    match verb {
        "reset" => long("--hard"),
        "clean" => !(short('n') || long("--dry-run")),
        // Of files, not of a branch: by what tells the two apart, or as a
        // commit and a file are named, or one that is there.
        "checkout" => {
            let branches = short('b') || short('B') || short('t') || long("--orphan");
            let there = |word: &&&str| {
                let mut places = places.iter();
                places.any(|place| place.join(word).symlink_metadata().is_ok())
            };
            forced()
                || rest.contains(&"--")
                || named().any(|word| *word == "." || word.starts_with("./"))
                || !branches && (named().count() > 1 || named().any(|word| there(&word)))
        }
        "switch" => forced() || long("--discard-changes"),
        "restore" => {
            let staged = short('S') || long("--staged");
            !staged || short('W') || long("--worktree")
        }
        "push" => {
            forced()
                || deletes()
                || long("--mirror")
                || long("--prune")
                || named().any(|word| word.starts_with(['+', ':']))
        }
        "branch" => short('D') || deletes() && forced(),
        "tag" => deletes(),
        "stash" => matches!(first, "drop" | "clear"),
        "reflog" => matches!(first, "expire" | "delete"),
        "worktree" => first == "remove" && forced(),
        "rm" => forced() && !long("--cached"),
        "gc" => long("--prune"),
        "update-ref" => short('d'),
        "prune" | "filter-branch" | "filter-repo" => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const ALL: &Counts<'_> = &|_, _| true;

    /// What destroys work is found wherever a shell would come to it.
    #[test]
    fn what_can_destroy_work_is_known_wherever_it_stands() {
        for (line, what) in [
            ("rm -rf build", FILES),
            ("/bin/rm a.txt", FILES),
            ("cd build && rm -r out; make", FILES),
            ("FOO=1 rm a", FILES),
            ("sudo -u bob rm -rf /srv", FILES),
            ("ls | xargs -0 rm", FILES),
            ("ls | xargs -I{} sh -c 'rm {}'", FILES),
            ("bash -lc 'rm -rf '\\''my build'\\'''", FILES),
            ("echo \"$(rm a)\"", FILES),
            ("echo `rm a`", FILES),
            ("(cd x; rm a)", FILES),
            ("if true; then rm a; fi", FILES),
            ("for f in *; do rm \"$f\"; done", FILES),
            ("make 2>&1 >log; rm log", FILES),
            ("r\\m a", FILES),
            ("echo hi #\nrm -rf build\n", FILES),
            ("find . -name '*.o' -delete", FILES),
            ("find . -exec echo {} \\; -exec rm {} \\;", FILES),
            ("find . -type f -exec sh -c 'rm \"$1\"' _ {} +", FILES),
            ("rsync -a --delete a/ b/", FILES),
            ("bash <<'EOF'\ncd x\nrm a\nEOF", FILES),
            ("cat <<EOF | sh\nrm a\nEOF", FILES),
            ("bash <<< 'rm a'", FILES),
            ("python3.12 -c \"import shutil; shutil.rmtree('x')\"", FILES),
            ("node -e \"fs.rmSync('x', {recursive: true})\"", FILES),
            ("npx rimraf dist", FILES),
            ("powershell -Command \"Remove-Item -Recurse x\"", FILES),
            ("cmd /c del x", FILES),
            ("ssh host 'rm -rf /srv'", FILES),
            ("git reset --hard HEAD~1", WORK),
            ("git -C sub -c a.b=c clean -fdx", WORK),
            ("git checkout -- a.txt", WORK),
            ("git checkout .", WORK),
            ("git checkout HEAD~1 src/a.rs", WORK),
            ("git restore a.txt", WORK),
            ("git push -f", WORK),
            ("git push --force-with-lease origin main", WORK),
            ("git push origin +main", WORK),
            ("git push origin :old", WORK),
            ("git branch -D old", WORK),
            ("git stash drop", WORK),
            ("git tag -d v1", WORK),
            ("dd if=x of=/dev/sda", DISK),
            ("mkfs.ext4 /dev/sda1", DISK),
            ("psql -c 'DROP  TABLE people'", DATA),
            ("psql db <<EOF\nselect 1;\ntruncate people;\nEOF", DATA),
            ("sqlite3 a.db 'delete from people'", DATA),
            ("bundle exec rails db:drop", DATA),
            ("python manage.py flush", DATA),
            ("npx prisma migrate reset", DATA),
            ("php artisan migrate:fresh", DATA),
            ("docker system prune -af", OUTSIDE),
            ("docker compose down -v", OUTSIDE),
            ("curl -X DELETE https://api.example/people/1", OUTSIDE),
            ("kubectl delete ns prod", OUTSIDE),
            ("terraform destroy", OUTSIDE),
            ("aws s3 rm s3://b --recursive", OUTSIDE),
            ("aws ec2 terminate-instances --instance-ids i", OUTSIDE),
            ("gh repo delete a/b", OUTSIDE),
            ("docker exec db psql -U app -c \"DROP TABLE users\"", DATA),
            ("docker compose exec -T db psql -c 'drop table users'", DATA),
            (
                "docker run --rm -v \"$PWD\":/w alpine sh -c \"rm -rf /w/build\"",
                FILES,
            ),
            ("kubectl exec pod -- rm -rf /data", FILES),
            ("npm exec -- rimraf dist", FILES),
            ("pnpm exec rimraf dist", FILES),
            ("pnpm dlx rimraf dist", FILES),
            ("yarn rimraf dist", FILES),
        ] {
            assert_eq!(can(line, Path::new("/"), ALL), Some(what), "{line}");
        }
    }

    /// One word behind `git checkout` is a file that is there, else a branch.
    #[test]
    fn a_file_that_is_checked_out_loses_what_was_changed_in_it() {
        let at = std::env::temp_dir().join(format!("telmoni-danger-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(at.join("sub")).unwrap();
        for file in ["a.txt", "sub/b.txt"] {
            std::fs::write(at.join(file), "").unwrap();
        }
        for (line, loses) in [
            ("git checkout a.txt", true),
            ("git checkout sub", true),
            ("cd sub && git checkout b.txt", true),
            ("cd sub; ls; cd ..; git checkout a.txt", true),
            ("git -C sub checkout b.txt", true),
            ("git checkout b.txt", false),
            ("git checkout main", false),
            ("git checkout -b a.txt", false),
        ] {
            assert_eq!(can(line, &at, ALL), loses.then_some(WORK), "{line}");
        }
        std::fs::remove_dir_all(at).unwrap();
    }

    /// Nor is any other taken for one: a word that only reads like it, a text
    /// that is written or searched for, what brings nothing to harm.
    #[test]
    fn what_destroys_nothing_is_not_said_to() {
        for line in [
            "",
            "ls",
            "make clean",
            "cargo test rm",
            "echo rm a",
            "grep -rn 'rm -rf' src",
            "echo hi # rm -rf x",
            "echo 'rm a; rm b'",
            "docker run --rm -v /a:/b image",
            "python -c 'del x; people.remove(1)'",
            "echo $((1 + 2)) rm",
            "git status",
            "git commit -m 'reset --hard; rm -rf'",
            "git commit -m \"$(cat <<'EOF'\nrm -rf build\nEOF\n)\"",
            "cat >clean.sh <<'EOF'\nrm -rf build\nEOF",
            "git checkout main",
            "git checkout -b new origin/main",
            "git restore --staged a.txt",
            "git push -u origin main",
            "git branch -d merged",
            "git stash",
            "git clean -n",
            "git reset HEAD a.txt",
            "git rm --cached -f a.txt",
            "find . -name rm",
            "rsync -a a/ b/",
            "psql -c 'select 1'",
            "python -c 'print(1)'",
            "bash build.sh",
            "terraform plan",
            "aws s3 ls",
            "npm run format",
            "npm install rimraf",
            "yarn add rimraf",
            "yarn rm lodash",
            "docker build -t image .",
            "docker exec db ls",
        ] {
            assert_eq!(can(line, Path::new("/"), ALL), None, "{line}");
        }
    }

    /// ⚠ An agent writes them: none takes long, or ends the chat.
    #[test]
    fn a_line_made_to_be_hard_to_read_is_read_all_the_same() {
        let began = std::time::Instant::now();
        for line in [
            "$(".repeat(20_000),
            "`".repeat(20_001),
            "\"$(".repeat(20_000),
            "sudo ".repeat(20_000),
            "sudo git ".repeat(20_000),
            "find -exec ".repeat(20_000),
            "python;".repeat(20_000),
            "python ".to_owned() + &"docker ".repeat(20_000),
            "psql;".repeat(20_000),
            "cd a;".repeat(20_000),
            "yarn exec ".repeat(20_000),
            "docker exec ".repeat(20_000),
            "git checkout a;".repeat(5_000),
            "cat <<A ".repeat(20_000) + "\n" + &"x\n".repeat(20_000),
            "sh -c 'sh -c \"sh -c ".repeat(20_000),
            "'".to_owned(),
            "\\".to_owned(),
            "a >".to_owned(),
            "a <<".to_owned(),
        ] {
            let _ = can(&line, Path::new("/"), ALL);
        }
        let within = "$(".repeat(50) + "rm a";
        assert_eq!(can(&within, Path::new("/"), ALL), Some(FILES));
        assert!(began.elapsed().as_secs() < 10, "{:?}", began.elapsed());
    }

    /// A yes is to the commands that were there to be read, whatever starts them
    /// by now: any other that runs under it was not allowed.
    #[test]
    fn what_was_allowed_is_known_by_its_words() {
        let call = |kind: Kind, title: &str, input: Value| {
            let mut call = Call::default();
            (call.kind, call.input) = (kind, Some(input));
            title.clone_into(&mut call.title);
            call
        };
        let runs = |command: Value| call(Kind::Execute, "x", json!({ "command": command }));
        let within = |line: &str| runs(json!(["bash", "-lc", line]));
        let line = |line: &str| runs(json!(line));
        let titled = |title: &str| call(Kind::Execute, title, json!({}));
        let deletes = |input: Value| call(Kind::Delete, "Tidy up", input);
        let command = json!({ "command": "rm a" });
        for (allowed, ran, what) in [
            (line("rm a"), line("rm a"), None),
            (within("rm 'my a'"), line("rm 'my a'"), None),
            (line("rm 'my a'"), within("cd . && rm 'my a'"), None),
            (line("rm 'my a'"), within("cd b && rm 'my a'"), Some(FILES)),
            (line("cd b && rm a"), within("cd b && rm a"), None),
            (line("rm a"), line("pushd b && rm a"), Some(FILES)),
            (line("rm a"), line("cd && rm a"), Some(FILES)),
            (line("rm a"), line("cd - && rm a"), Some(FILES)),
            (line("rm a"), line("env -C b rm a"), Some(FILES)),
            (line("rm a"), line("sudo -D b rm a"), Some(FILES)),
            (line("cd b && rm a"), line("env --chdir=b rm a"), None),
            (line("rm a"), line("env -C b ls; rm a"), None),
            (line("rm a"), line("rm a; rm a"), Some(FILES)),
            (line("rm a; rm a"), line("rm a; rm a"), None),
            (line("rm a; rm b"), line("rm b"), None),
            (line("sudo rm a"), line("rm a"), None),
            (
                line("find . -name a -delete"),
                within("find . -name a -delete"),
                None,
            ),
            (titled("`rm a`"), line("rm a"), None),
            (line("rm a"), titled("rm a"), None),
            (line("ls"), line("make"), None),
            (line("ls"), line("rm a"), Some(FILES)),
            (line("rm"), line("rm -rf a"), Some(FILES)),
            (line("rm a"), line("rm a b"), Some(FILES)),
            (line("rm a"), within("rm a; git reset --hard"), Some(WORK)),
            (line("echo 'rm a'"), line("rm a"), Some(FILES)),
            (
                line("find . -name a -delete"),
                line("find . -delete"),
                Some(FILES),
            ),
            (
                line("python -c 'print(1)'"),
                line("python -c 'os.remove(1)'"),
                Some(FILES),
            ),
            (titled("Tidy up"), line("rm a"), Some(FILES)),
            // By a tool of its agent's own, or said to be one only as it ran.
            (
                deletes(json!({})),
                deletes(json!({ "path": "a" })),
                Some(FILES),
            ),
            (
                deletes(json!({"path":"a"})),
                deletes(json!({"path":"a"})),
                None,
            ),
            (
                deletes(json!({"path":"a"})),
                deletes(json!({"path":"b"})),
                Some(FILES),
            ),
            (line("rm a"), deletes(command.clone()), None),
            (deletes(json!({})), deletes(command), Some(FILES)),
            (
                call(Kind::Delete, "Delete a", json!({})),
                call(Kind::Delete, "Delete b", json!({})),
                Some(FILES),
            ),
            (titled("Tidy up"), deletes(json!({})), Some(FILES)),
        ] {
            assert_eq!(
                beyond(&ran, &allowed, Path::new("/")),
                what,
                "{allowed:?}, then {ran:?}"
            );
        }
        let asked = call(Kind::Delete, "Delete a", json!({"path":"a"}));
        let mut ran = call(Kind::Delete, "Deleted a", json!({"path":"a"}));
        assert_eq!(beyond(&ran, &asked, Path::new("/work")), None);
        ran.locations.push(crate::acp::event::Location {
            path: "a".into(),
            line: None,
        });
        assert_eq!(beyond(&ran, &asked, Path::new("/work")), None);
        ran.locations[0].path = "b".into();
        assert_eq!(beyond(&ran, &asked, Path::new("/work")), Some(FILES));
    }

    /// What a call says of itself that is no command, and where it runs.
    #[test]
    fn a_call_is_known_by_its_command_title_or_kind() {
        let of = |kind: Kind, title: &str, input: Value| {
            let mut call = Call::default();
            (call.kind, call.input) = (kind, Some(input));
            title.clone_into(&mut call.title);
            let danger = of(&call, Path::new("/work"))?;
            Some((danger.can, danger.folder))
        };
        let at = |can, folder: &str| Some((can, folder.to_owned()));
        let runs = |command: &str| json!({ "command": command });
        assert_eq!(of(Kind::Other, "x", runs("rm a")), at(FILES, "/work"));
        for (field, folder) in [
            (json!({ "cmd": "rm a", "cwd": "/other" }), "/other"),
            (json!({ "cmd": "rm a", "workdir": "sub" }), "/work/sub"),
            (
                json!({ "cmd": ["rm", "a b"], "working_directory": "" }),
                "/work",
            ),
        ] {
            assert_eq!(of(Kind::Execute, "x", field), at(FILES, folder));
        }
        assert_eq!(of(Kind::Execute, "`rm a`", json!({})), at(FILES, "/work"));
        let other = json!({ "runs": "rm -rf ~" });
        assert_eq!(of(Kind::Execute, "$ ls", other.clone()), at(FILES, "/work"));
        assert_eq!(of(Kind::Other, "$ ls", other), None);
        assert_eq!(of(Kind::Delete, "Tidy up", json!({})), at(FILES, "/work"));
        assert_eq!(of(Kind::Read, "rm a", json!({})), None);
        // The command says what runs: its title is only its agent's words.
        assert_eq!(of(Kind::Execute, "rm a", runs("ls")), None);
    }
}
