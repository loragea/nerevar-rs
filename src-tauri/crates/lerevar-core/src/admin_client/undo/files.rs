//! The files of mods that an apply deletes at the host, put aside on the co-admin's own
//! computer so that they can be sent back.
//!
//! They come from the server as the co-admin has joined it, which is on this computer as a
//! player has it. Right after an apply most co-admins sync and try the game, and that
//! takes the old files away. So they are put aside before it, as hard links: that takes no
//! room for as long as the server's own folder has them too, and nobody writes into a synced
//! file (`sync_client/shared_files.rs`).

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::admin::validate_staged_package_name;
use crate::data::{InstanceConfig, LerevarConfig};
use crate::instance_data::checksum::hash_package_directory;
use crate::instance_data::{
    lerevar_dir, package_abs_path, resolve_package_data_dir, ManifestPackage,
};
use crate::lerevar_server::MAX_PACKAGE_UPLOAD_BYTES;
use crate::sync_client::fetch_full_manifest;
use crate::sync_client::shared_files::take_from_other_servers;

/// Beside the server's packages, so that both are on one disk.
fn folder_in(data_dir: &Path) -> PathBuf {
    lerevar_dir(data_dir).join("undo")
}

/// Packages as the host had them. The files go when this is dropped.
#[derive(Debug, Default)]
pub struct Kept {
    pub folder: PathBuf,
    pub packages: Vec<ManifestPackage>,
}

impl Drop for Kept {
    fn drop(&mut self) {
        if !self.folder.as_os_str().is_empty() {
            delete(&self.folder);
        }
    }
}

fn delete(folder: &Path) {
    match std::fs::remove_dir_all(folder) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            log::warn!("Failed to delete {}: {error}", folder.display());
        }
        _ => {}
    }
}

/// Puts aside those of the `packages` that this computer has just as the host has them now,
/// in the folder of the server as it was `joined`. Whatever stands in the way only means that
/// they are not there.
pub async fn keep(packages: &[String], joined: &InstanceConfig) -> Kept {
    let (Some(host), Some(port)) = (&joined.remote_host, joined.remote_sync_port) else {
        return Kept::default();
    };
    let mut manifest = match fetch_full_manifest(host, port, joined.sync_password.as_deref()).await
    {
        Ok(manifest) => manifest,
        Err(error) => {
            log::warn!("No old files are put aside: {error}");
            return Kept::default();
        }
    };
    let size = |package: &ManifestPackage| {
        let sizes = package.files.iter().map(|file| file.size);
        sizes.fold(0, u64::saturating_add)
    };
    let is_wanted = |package: &ManifestPackage| {
        let name = &package.relative_dir;
        packages.iter().any(|wanted| wanted.eq_ignore_ascii_case(name))
            // The host would not take it back.
            && validate_staged_package_name(name).is_ok_and(|taken| taken == *name)
            && size(package) <= MAX_PACKAGE_UPLOAD_BYTES
    };
    manifest.packages.retain(is_wanted);
    if manifest.packages.is_empty() {
        return Kept::default();
    }

    let data_dir = resolve_package_data_dir(joined);
    let folder = folder_in(&data_dir).join(uuid::Uuid::new_v4().to_string());
    let put_aside = tokio::task::spawn_blocking(move || {
        let mut kept = Kept {
            folder,
            packages: Vec::new(),
        };
        let (from, go_on) = ([data_dir], AtomicBool::new(false));
        if let Err(error) = take_from_other_servers(&from, &kept.folder, &manifest, &go_on) {
            log::warn!("No old files are put aside: {error}");
            return kept;
        }
        // They may have been changed since they were synced, or a sync did not get to its end.
        manifest.packages.retain(|package| {
            let place = package_abs_path(&kept.folder, &package.relative_dir);
            hash_package_directory(&place, None)
                .is_ok_and(|found| found.tree_checksum == package.tree_checksum)
        });
        kept.packages = manifest.packages;
        kept
    });
    put_aside.await.unwrap_or_default()
}

/// Deletes all that is put aside. What an app that was killed has left behind goes like this
/// at the next start.
pub fn delete_all(config: &LerevarConfig) {
    for data_dir in crate::sync_client::other_joined_servers(config, "") {
        delete(&folder_in(&data_dir));
    }
}
