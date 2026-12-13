use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::{confined, inside};
use crate::storage::{private_dir, private_file};

const EXPANDED_MOST: u64 = 2 << 30;
const ENTRIES_MOST: usize = 65_536;

#[derive(Clone, Copy)]
enum Format {
    TarGz,
    TarBz2,
    Tar,
    Zip,
}

/// What `unpack` reads, by how the download's name ends: one list, so a
/// name the registry offers is never one `unpack` takes for the program.
const UNPACKED: [(&str, Format); 6] = [
    (".tar.gz", Format::TarGz),
    (".tgz", Format::TarGz),
    (".tar.bz2", Format::TarBz2),
    (".tbz2", Format::TarBz2),
    (".tar", Format::Tar),
    (".zip", Format::Zip),
];

/// Names of compressed files, archives and packages: never installed as the program itself.
const PACKED: [&str; 19] = [
    ".gz", ".bz2", ".xz", ".zst", ".lz", ".lzma", ".lz4", ".7z", ".rar", ".cab", ".msi", ".txz",
    ".tbz", ".tlz", ".tzst", ".dmg", ".pkg", ".deb", ".rpm",
];

fn unpacked_as(name: &str) -> Option<Format> {
    UNPACKED
        .iter()
        .find(|(end, _)| name.ends_with(end))
        .map(|&(_, format)| format)
}

pub(super) fn unsupported_archive(name: &str) -> bool {
    unpacked_as(name).is_none() && PACKED.iter().any(|kind| name.ends_with(kind))
}

/// Archive links are deferred so no entry is ever written through one.
struct Extraction<'a> {
    root: &'a Path,
    left: u64,
    links: Vec<(PathBuf, PathBuf, bool)>,
}

impl Extraction<'_> {
    fn path(&self, name: &Path) -> Result<PathBuf> {
        let mut path = self.root.to_owned();
        for part in name.components() {
            match part {
                Component::CurDir => {}
                Component::Normal(name) if name.to_str().and_then(inside).is_some() => {
                    path.push(name);
                }
                _ => bail!("an archive entry has an invalid path"),
            }
        }
        Ok(path)
    }

    fn file(&mut self, path: &Path, read: &mut impl Read, size: u64, mode: u32) -> Result<()> {
        if size > self.left {
            bail!("the unpacked build exceeds its size limit");
        }
        private_dir(path.parent().context("missing archive folder")?)?;
        let mut out = private_file().write(true).create_new(true).open(path)?;
        let len = io::copy(&mut read.take(size + 1), &mut out)?;
        if len != size {
            bail!("an archive entry does not match its declared size");
        }
        self.left -= len;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if mode & 0o111 != 0 { 0o700 } else { 0o600 };
            out.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        Ok(())
    }

    fn link(&mut self, path: PathBuf, target: &Path, relative: bool) -> Result<()> {
        let mut source = if relative {
            path.parent().context("missing link parent")?.to_owned()
        } else {
            self.root.to_owned()
        };
        for part in target.components() {
            match part {
                Component::CurDir => {}
                Component::Normal(name) if name.to_str().and_then(inside).is_some() => {
                    source.push(name);
                }
                Component::ParentDir if source != self.root => {
                    source.pop();
                }
                _ => bail!("an archive link leaves its folder"),
            }
        }
        private_dir(path.parent().context("missing link parent")?)?;
        self.links.push((path, source, relative));
        Ok(())
    }

    fn finish(self) -> Result<()> {
        #[cfg(unix)]
        for (path, target, symbolic) in &self.links {
            if *symbolic {
                let parent = path.parent().context("missing link parent")?;
                let mut relative = PathBuf::new();
                for _ in parent.strip_prefix(self.root)?.components() {
                    relative.push("..");
                }
                relative.push(target.strip_prefix(self.root)?);
                std::os::unix::fs::symlink(relative, path)?;
            }
        }
        for (path, target, symbolic) in &self.links {
            if cfg!(unix) && *symbolic {
                continue;
            }
            if !target.symlink_metadata()?.is_file() || !confined(self.root, target) {
                bail!("an archive link does not name a file in its folder");
            }
            fs::hard_link(target, path)?;
        }
        if self
            .links
            .iter()
            .any(|(path, _, _)| !confined(self.root, path))
        {
            bail!("an archive link does not resolve inside its folder");
        }
        Ok(())
    }
}

/// Caps the tar stream, including padding and metadata, before indexing its entries.
fn unpack_tar(read: impl Read, scratch: &Path, into: &mut Extraction<'_>) -> Result<()> {
    let mut file = private_file()
        .read(true)
        .write(true)
        .create_new(true)
        .open(scratch.join("archive.tar"))?;
    if io::copy(&mut read.take(EXPANDED_MOST + 1), &mut file)? > EXPANDED_MOST {
        bail!("the unpacked build exceeds its size limit");
    }
    file.rewind()?;
    let mut archive = tar::Archive::new(&mut file);
    for (n, entry) in archive.entries_with_seek()?.raw(true).enumerate() {
        let entry = entry?;
        let kind = entry.header().entry_type();
        if kind.is_gnu_sparse() {
            bail!("unsupported sparse tar entry");
        }
        if n >= ENTRIES_MOST || (!kind.is_file() && entry.size() > 65_536) {
            bail!("the archive exceeds its entry or metadata limit");
        }
    }
    file.rewind()?;
    let mut archive = tar::Archive::new(file);
    for entry in archive.entries_with_seek()? {
        let mut entry = entry?;
        // A PAX override must not move the next header past the entries preflight inspected.
        if entry.size() != entry.header().entry_size()? {
            bail!("the PAX size disagrees with the tar header");
        }
        let path = into.path(&entry.path()?)?;
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            private_dir(&path)?;
        } else if kind.is_file() {
            let size = entry.size();
            let mode = entry.header().mode()?;
            into.file(&path, &mut entry, size, mode)?;
        } else if kind.is_symlink() || kind.is_hard_link() {
            let target = entry.link_name()?.context("missing archive link target")?;
            into.link(path, &target, kind.is_symlink())?;
        } else if !kind.is_pax_global_extensions() {
            bail!("unsupported tar entry type");
        }
    }
    Ok(())
}

/// The zip crate reads as many central entries as a ZIP64 end record it would
/// accept declares (disk 0, both counts equal) before `ENTRIES_MOST` applies.
fn zip64_within_limit(file: &mut File) -> Result<()> {
    const MAGIC: &[u8] = b"PK\x06\x06";
    // Through the record's two entry counts, at 24 and 32.
    const RECORD: usize = 40;
    let mut window = Vec::new();
    let mut chunk = vec![0; 1 << 20];
    loop {
        let read = file.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        window.extend_from_slice(chunk.get(..read).unwrap_or_default());
        let complete = window.len().saturating_sub(RECORD - 1);
        for record in window.windows(RECORD) {
            if record.starts_with(MAGIC) {
                let field = |from: usize, len: usize| {
                    let mut bytes = [0; 8];
                    if let (Some(to), Some(read)) =
                        (bytes.get_mut(..len), record.get(from..from + len))
                    {
                        to.copy_from_slice(read);
                    }
                    u64::from_le_bytes(bytes)
                };
                let (disk, on_disk, total) = (field(16, 4), field(24, 8), field(32, 8));
                if disk == 0 && on_disk == total && total > ENTRIES_MOST as u64 {
                    bail!("the archive exceeds its entry limit");
                }
            }
        }
        window.drain(..complete);
    }
    file.rewind()?;
    Ok(())
}

fn unpack_zip(mut file: File, into: &mut Extraction<'_>) -> Result<()> {
    zip64_within_limit(&mut file)?;
    let mut archive = zip::ZipArchive::new(file)?;
    if archive.has_duplicate_names() {
        bail!("the archive has duplicate entry names");
    }
    if archive.len() > ENTRIES_MOST {
        bail!("the archive exceeds its entry limit");
    }
    for n in 0..archive.len() {
        let mut entry = archive.by_index(n)?;
        let path = into.path(
            &entry
                .enclosed_name()
                .context("an archive entry has an invalid path")?,
        )?;
        if entry.is_dir() {
            private_dir(&path)?;
        } else if entry.is_symlink() {
            let mut target = String::new();
            let bytes = entry.take(4097).read_to_string(&mut target)?;
            if bytes > 4096 {
                bail!("an archive link target is too long");
            }
            into.left = into
                .left
                .checked_sub(bytes as u64)
                .context("the unpacked build exceeds its size limit")?;
            into.link(path, Path::new(&target), true)?;
        } else if entry.is_file() {
            let size = entry.size();
            let mode = entry.unix_mode().unwrap_or(0o600);
            into.file(&path, &mut entry, size, mode)?;
        } else {
            bail!("unsupported zip entry type");
        }
    }
    Ok(())
}

pub(super) fn unpack(archive: &str, mut file: File, into: &Path, command: &Path) -> Result<()> {
    let name = reqwest::Url::parse(archive)?.path().to_ascii_lowercase();
    let mut extraction = Extraction {
        root: into,
        left: EXPANDED_MOST,
        links: Vec::new(),
    };
    let scratch = into.parent().context("missing installation folder")?;
    match unpacked_as(&name) {
        Some(Format::TarGz) => unpack_tar(
            flate2::read::MultiGzDecoder::new(file),
            scratch,
            &mut extraction,
        )?,
        Some(Format::TarBz2) => unpack_tar(
            bzip2::read::MultiBzDecoder::new(file),
            scratch,
            &mut extraction,
        )?,
        Some(Format::Tar) => unpack_tar(file, scratch, &mut extraction)?,
        Some(Format::Zip) => unpack_zip(file, &mut extraction)?,
        None if unsupported_archive(&name) => {
            bail!("the download is an archive of a kind this CLI does not unpack")
        }
        None => {
            let length = file.metadata()?.len();
            extraction.file(&extraction.path(command)?, &mut file, length, 0o700)?;
        }
    }
    extraction.finish()
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;
    use crate::agents::home;
    #[cfg(unix)]
    use crate::agents::{MANIFEST, is_part};
    use crate::storage::delete_tree;

    /// A compressed file or package is refused, never installed as the program itself.
    #[test]
    fn a_packed_download_is_never_taken_for_the_program() {
        let home = home("packed");
        let into = home.join("build");
        private_dir(&into).unwrap();
        let download = home.join("download");
        fs::write(&download, b"\x1f\x8b").unwrap();
        for name in ["a.gz", "a.7z", "a.tar.lz", "a.msi", "a.tbz", "a.tar.xz"] {
            let file = File::open(&download).unwrap();
            let refused = unpack(
                &format!("https://example.com/{name}"),
                file,
                &into,
                "a".as_ref(),
            );
            assert!(refused.is_err(), "{name}");
        }
        assert!(!into.join("a").exists());
        for name in [
            "a",
            "a-1.2.3-linux-x64",
            "a.exe",
            "a.tar.gz",
            "a.tgz",
            "a.zip",
        ] {
            assert!(!unsupported_archive(&format!("/{name}")), "{name}");
        }
        delete_tree(&home).unwrap();
    }

    /// Link targets count against the archive's expanded size.
    #[test]
    fn zip_link_targets_share_the_file_data_budget() {
        let home = home("zip-link-budget");
        private_dir(&home).unwrap();
        let path = home.join("build.zip");
        let mut archive = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        archive.start_file("p", options).unwrap();
        archive.write_all(b"ab").unwrap();
        archive.add_symlink("launcher", "p", options).unwrap();
        archive.finish().unwrap();
        for left in [2u64, 3] {
            let root = home.join(left.to_string());
            private_dir(&root).unwrap();
            let mut into = Extraction {
                root: &root,
                left,
                links: Vec::new(),
            };
            let unpacked = unpack_zip(File::open(&path).unwrap(), &mut into);
            if left == 2 {
                assert!(unpacked.unwrap_err().to_string().contains("size limit"));
            } else {
                unpacked.unwrap();
                assert_eq!(into.left, 0);
                into.finish().unwrap();
                assert_eq!(fs::read(root.join("launcher")).unwrap(), b"ab");
            }
        }
        delete_tree(&home).unwrap();
    }

    /// A PAX size that disagrees with its entry's header is refused before anything is written.
    #[test]
    fn tar_preflight_and_extraction_use_the_same_entry_sizes() {
        let home = home("pax-size");
        for (declared, valid) in [("3", true), ("2", false)] {
            let scratch = home.join(declared);
            let root = scratch.join("build");
            private_dir(&root).unwrap();
            let mut tar = tar::Builder::new(Vec::new());
            tar.append_pax_extensions([("size", declared.as_bytes())])
                .unwrap();
            let mut header = tar::Header::new_gnu();
            header.set_size(3);
            header.set_mode(0o755);
            tar.append_data(&mut header, "program", b"abc".as_slice())
                .unwrap();
            let bytes = tar.into_inner().unwrap();
            let mut into = Extraction {
                root: &root,
                left: EXPANDED_MOST,
                links: Vec::new(),
            };
            let unpacked = unpack_tar(bytes.as_slice(), &scratch, &mut into);
            if valid {
                unpacked.unwrap();
                assert_eq!(fs::read(root.join("program")).unwrap(), b"abc");
            } else {
                assert!(unpacked.unwrap_err().to_string().contains("PAX size"));
                assert!(!root.join("program").exists());
            }
        }
        delete_tree(&home).unwrap();
    }

    /// A ZIP64 end record declaring more entries than the limit is refused before the archive is read.
    #[test]
    fn a_zip64_record_over_the_entry_limit_is_refused_first() {
        let home = home("zip64");
        private_dir(&home).unwrap();
        let record = |disk: u32, on_disk: u64, count: u64| {
            let mut bytes = b"PK\x06\x06".to_vec();
            bytes.extend([0; 12]);
            bytes.extend(disk.to_le_bytes());
            bytes.extend([0; 4]);
            bytes.extend(on_disk.to_le_bytes());
            bytes.extend(count.to_le_bytes());
            bytes.extend([0; 16]);
            bytes
        };
        let over = ENTRIES_MOST as u64 + 1;
        for ((disk, on_disk, count), padding, refused) in [
            ((0, over, over), 0, true),
            // Split across two reads, the record is still found.
            ((0, 70_000, 70_000), (1 << 20) - 10, true),
            ((0, 65_536, 65_536), 5, false),
            // The signature by chance in compressed data is no record the crate reads.
            ((7, over, over), 0, false),
            ((0, 1, over), 0, false),
        ] {
            let path = home.join("archive.zip");
            let mut bytes = vec![b'x'; padding];
            bytes.extend(record(disk, on_disk, count));
            fs::write(&path, bytes).unwrap();
            let mut file = File::open(&path).unwrap();
            let checked = zip64_within_limit(&mut file);
            assert_eq!(checked.is_err(), refused, "{count} after {padding}");
            if !refused {
                assert_eq!(file.stream_position().unwrap(), 0);
            }
        }
        fs::write(home.join("archive.zip"), record(0, 70_000, 70_000)).unwrap();
        let file = File::open(home.join("archive.zip")).unwrap();
        let mut into = Extraction {
            root: &home,
            left: EXPANDED_MOST,
            links: Vec::new(),
        };
        let error = unpack_zip(file, &mut into).unwrap_err();
        assert!(error.to_string().contains("entry limit"), "{error}");
        delete_tree(&home).unwrap();
    }

    /// Commands, version names and links accepted for installation stay under the agent's own folder.
    #[cfg(unix)]
    #[test]
    fn only_internal_commands_and_links_are_accepted() {
        use std::os::unix::fs::symlink;
        let home = home("boundaries");
        let version = home.join("mine/1.0.0");
        private_dir(&version).unwrap();
        let mut extraction = Extraction {
            root: &version,
            left: 3,
            links: Vec::new(),
        };
        assert!(extraction.path(Path::new("../other")).is_err());
        assert!(
            extraction
                .link(version.join("link"), Path::new("../other"), true)
                .is_err()
        );
        assert!(
            extraction
                .file(&version.join("large"), &mut &b"four"[..], 4, 0o755)
                .is_err()
        );
        assert!(!is_part("1.0.0/") && !is_part(MANIFEST));
        extraction
            .file(&version.join("program"), &mut &b"abc"[..], 3, 0o6755)
            .unwrap();
        extraction
            .link(version.join("launcher"), Path::new("program"), true)
            .unwrap();
        extraction.finish().unwrap();
        let manifest = home.join("mine").join(MANIFEST);
        fs::write(
            &manifest,
            r#"{"version":"1.0.0","command":"1.0.0/launcher"}"#,
        )
        .unwrap();
        assert_eq!(crate::agents::scan::installed_in(&home).len(), 1);
        fs::remove_file(version.join("launcher")).unwrap();
        let outside = home.join("outside");
        fs::rename(version.join("program"), &outside).unwrap();
        symlink(outside, version.join("launcher")).unwrap();
        assert!(crate::agents::scan::installed_in(&home).is_empty());
        delete_tree(&home).unwrap();
    }
}
