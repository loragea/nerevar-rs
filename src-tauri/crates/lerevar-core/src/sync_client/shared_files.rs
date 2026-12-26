//! Files a server needs that the player already has from another one.
//!
//! Servers of the same group mostly run the same mods, and mods are large. A
//! file with the same checksum is therefore taken from the folder of another
//! server the player has joined, as a hard link: it is downloaded once and
//! takes up room once, while every server keeps a whole folder of its own. The
//! file system removes it with the last server that has it, so there is no
//! shared store to look after.
//!
//! Lerevar never writes into a file it has synced. It puts a new one in its
//! place (`download`), which leaves the other server's link as it was. That has
//! to hold whatever the manifest says, which may come from a hijacked host and
//! name one path twice.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rayon::prelude::*;

use crate::data::LerevarConfig;
use crate::instance_data::{
    load_manifest, manifest_path, package_abs_path, resolve_package_data_dir, LerevarManifest,
    ManifestFileEntry,
};
use crate::sync_paths::refuse_escaping_paths;

use super::part_file::may_be_taken_for_a_part;
use super::sync_state::{is_verified_in, load_sync_state};

/// The data folders of every other server the player has joined. A server they
/// host is not among them: its files are the owner's, who may change them where
/// they are, and with them every link.
pub fn other_joined_servers(config: &LerevarConfig, instance_id: &str) -> Vec<PathBuf> {
    config
        .synced_instances
        .iter()
        .flatten()
        .filter(|instance| instance.id != instance_id)
        .map(resolve_package_data_dir)
        .collect()
}

/// Puts files from `other_servers` where `manifest` wants them in `data_dir`,
/// and returns how many.
///
/// Nothing is certain about them yet: a file may have been changed since it was
/// synced. The caller checks each against the manifest, as it does whatever it
/// finds in the folder, and downloads those that do not match. What the sync
/// state counts as checked is not looked at again, so none is put there.
pub fn take_from_other_servers(
    other_servers: &[PathBuf],
    data_dir: &Path,
    manifest: &LerevarManifest,
    cancel: &AtomicBool,
) -> Result<usize, String> {
    let checked = load_sync_state(data_dir, manifest)?.completed;
    let missing: Vec<(PathBuf, &ManifestFileEntry)> = files_of(data_dir, manifest)
        .filter(|(_, package, entry)| !is_verified_in(&checked, package, entry))
        .filter(|(path, _, entry)| !is_file_of_size(path, entry.size))
        .map(|(path, _, entry)| (path, entry))
        .collect();
    if missing.is_empty() {
        return Ok(0);
    }

    let wanted: HashSet<&str> = missing
        .iter()
        .map(|(_, entry)| entry.checksum.as_str())
        .collect();
    let mut found: HashMap<String, PathBuf> = HashMap::new();
    for other in other_servers {
        let (Some(theirs), Ok(root)) = (synced_manifest(other), other.canonicalize()) else {
            continue;
        };
        for (path, _, entry) in files_of(other, &theirs) {
            if wanted.contains(entry.checksum.as_str())
                && !found.contains_key(&entry.checksum)
                && is_file_of_size(&path, entry.size)
                && path
                    .canonicalize()
                    .is_ok_and(|real| real.starts_with(&root))
            {
                found.insert(entry.checksum.clone(), path);
            }
        }
    }

    Ok(missing
        .par_iter()
        .filter(|(wanted, entry)| {
            !cancel.load(Ordering::Relaxed)
                && found
                    .get(&entry.checksum)
                    .is_some_and(|have| link(have, wanted).is_ok())
        })
        .count())
}

fn files_of<'a>(
    data_dir: &'a Path,
    manifest: &'a LerevarManifest,
) -> impl Iterator<Item = (PathBuf, &'a str, &'a ManifestFileEntry)> {
    manifest.packages.iter().flat_map(move |package| {
        let folder = package_abs_path(data_dir, &package.relative_dir);
        let files = package.files.iter();
        files
            .filter(|entry| !may_be_taken_for_a_part(&entry.path))
            .map(move |entry| (folder.join(&entry.path), package.id.as_str(), entry))
    })
}

fn synced_manifest(data_dir: &Path) -> Option<LerevarManifest> {
    if !manifest_path(data_dir).is_file() {
        return None;
    }
    let read = load_manifest(data_dir);
    // Checked when it was fetched, but a file on disk may be older than that rule.
    read.and_then(|manifest| refuse_escaping_paths(&manifest).map(|()| manifest))
        .inspect_err(|error| log::warn!("Not sharing files of {}: {error}", data_dir.display()))
        .ok()
}

/// A file itself, not a link to one somewhere else. Whether a folder above it is
/// such a link shows only in where the file really is.
fn is_file_of_size(path: &Path, size: u64) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|found| found.is_file() && found.len() == size)
}

/// Links `wanted` to the file at `have`. Another drive, or a file system
/// without hard links, gets a copy, which still saves the download.
fn link(have: &Path, wanted: &Path) -> std::io::Result<()> {
    if let Some(folder) = wanted.parent() {
        std::fs::create_dir_all(folder)?;
    }
    // One that cannot be read could not be checked either, and would end the sync.
    let mut source = File::open(have)?;
    // An older version may be there.
    match std::fs::remove_file(wanted) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    if std::fs::hard_link(have, wanted).is_ok() {
        return Ok(());
    }
    // Only ever into a file of its own: by now `wanted` may be a link to another
    // server's, made for the same path a moment ago.
    let mut copy = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(wanted)?;
    std::io::copy(&mut source, &mut copy)
        .map(|_| ())
        .inspect_err(|_| {
            // On a full disk, what there is of it only takes up room.
            let _ = std::fs::remove_file(wanted);
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(below: &Path, name: &str) -> Self {
            let folder = below.join(format!("lerevar-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(&folder).unwrap();
            Folder(folder)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A manifest may name one path many times, with different checksums, and
    /// then several threads put a file there at once.
    #[test]
    fn many_links_at_one_place_leave_the_other_servers_files_whole() {
        let folder = Folder::new(&std::env::temp_dir(), "links-at-once");
        let have: Vec<PathBuf> = (0..8).map(|n| folder.0.join(format!("have-{n}"))).collect();
        for (n, path) in have.iter().enumerate() {
            std::fs::write(path, [n as u8; 4096]).unwrap();
        }
        let wanted = folder.0.join("wanted");
        for _ in 0..200 {
            std::thread::scope(|scope| {
                for path in &have {
                    let wanted = &wanted;
                    scope.spawn(move || link(path, wanted));
                }
            });
            for (n, path) in have.iter().enumerate() {
                let now = std::fs::read(path).unwrap();
                assert!(now == [n as u8; 4096], "have-{n}: {} bytes", now.len());
            }
        }
    }

    /// Windows keeps a file that a program has open from being replaced or
    /// removed, but only under the name it was opened by. So the game played on
    /// one server does not hold up a sync of another.
    #[cfg(windows)]
    #[test]
    fn a_file_open_in_the_game_does_not_hold_up_another_server() {
        use std::os::windows::fs::OpenOptionsExt;
        let folder = Folder::new(&std::env::temp_dir(), "links-open");
        let path = |name: &str| folder.0.join(name);
        let (ones, twos, new) = (path("one"), path("two"), path("new"));
        std::fs::write(&ones, "a mod").unwrap();
        std::fs::write(&new, "its next version").unwrap();
        link(&ones, &twos).unwrap();
        // As C and C++ programs open a file: others may read and write it.
        let _game = OpenOptions::new()
            .read(true)
            .share_mode(0x1 | 0x2)
            .open(&ones)
            .unwrap();
        std::fs::rename(&new, &twos).unwrap();
        link(&ones, &twos).unwrap();
        std::fs::remove_file(&twos).unwrap();
        assert_eq!(std::fs::read(&ones).unwrap(), b"a mod");
    }

    /// `/dev/shm` is in memory, so nothing outside it can be linked to.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_on_another_drive_is_copied() {
        use std::os::unix::fs::MetadataExt;
        let shm = Path::new("/dev/shm");
        let here = Folder::new(&std::env::temp_dir(), "links-drive");
        let device = |path: &Path| std::fs::metadata(path).unwrap().dev();
        if !shm.is_dir() || device(shm) == device(&here.0) {
            return;
        }
        let there = Folder::new(shm, "links-drive");
        let (have, wanted) = (there.0.join("have"), here.0.join("mods/wanted"));
        std::fs::write(&have, "a texture").unwrap();
        link(&have, &wanted).unwrap();
        assert_eq!(std::fs::read(&wanted).unwrap(), b"a texture");
        // An older version there makes way.
        std::fs::write(&have, "another one").unwrap();
        link(&have, &wanted).unwrap();
        assert_eq!(std::fs::read(&wanted).unwrap(), b"another one");
    }
}
