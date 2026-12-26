//! Sending mod archives to a host: what can be sent, how far it is, and
//! calling it off. A `.7z` or `.rar` is made a `.zip` of first (`repack.rs`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use super::archive::package_name_from_archive;
use super::client::AdminClient;
use super::host_text::with_clean_names;
use super::problem::{AdminProblem, AdminProblemKind};
use super::repack::{pack, repack, Repacked};
use crate::admin::{validate_staged_package_name, AdminStatus, StagedPackage};
use crate::instance_data::ManifestPackage;
use crate::lerevar_server::MAX_PACKAGE_UPLOAD_BYTES;
use crate::reporter::{emit_event, EventSink};
use crate::runtime::acquire::detect_archive_format;

/// Event that says how far an upload is ([`AdminUploadProgress`]).
pub const ADMIN_UPLOAD_EVENT: &str = "co-admin-upload";

const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

/// An archive somebody chose to upload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ChosenArchive {
    pub path: String,
    pub file_name: String,
    pub size_bytes: u64,
    /// The name its package would get, or an empty one if the file's own name
    /// will not do.
    pub package_name: String,
    /// Why the host would not take it.
    pub problem: Option<String>,
}

impl ChosenArchive {
    fn inspect(path: &Path) -> Self {
        let size = std::fs::metadata(path).map(|file| file.len());
        Self {
            path: path.to_string_lossy().into_owned(),
            file_name: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            size_bytes: *size.as_ref().unwrap_or(&0),
            package_name: package_name_from_archive(path).unwrap_or_default(),
            problem: archive_problem(path).err(),
        }
    }
}

/// Found out here, since the host only says so after the last byte.
fn archive_problem(path: &Path) -> Result<(), String> {
    let size = std::fs::metadata(path)
        .map_err(|error| format!("It cannot be read: {error}."))?
        .len();
    if size > MAX_PACKAGE_UPLOAD_BYTES {
        return Err("It is larger than 4 GiB, which is the most a host takes.".to_string());
    }
    let repacked = Repacked::of(path).map_err(|error| format!("It cannot be read: {error}."))?;
    if let Some(format) = repacked {
        return format.problem(path);
    }
    detect_archive_format(path).map(drop).map_err(|_| {
        "Only .zip, .7z, .rar and .tar.gz archives can be uploaded. Unpack this one, and pack its \
         files as a .zip."
            .to_string()
    })
}

/// Opens what a host is sent of `archive`: the file itself, or a `.zip` of what is in it where
/// a host cannot unpack it. That one is made in `folder`, takes at most the room of the
/// unpacked mod and 4 GiB, and is gone when it is closed.
///
/// `told` hears how many bytes are unpacked for it, and of how many.
pub async fn open_for_host(
    archive: &Path,
    folder: &Path,
    stop: CancellationToken,
    told: impl FnMut(u64, u64) + Send + 'static,
) -> Result<tokio::fs::File, AdminProblem> {
    let problem = |reason: String| AdminProblem::local(format!("{}: {reason}", archive.display()));
    let unreadable = |error: std::io::Error| problem(format!("It cannot be read: {error}."));
    let Some(format) = Repacked::of(archive).map_err(unreadable)? else {
        return tokio::fs::File::open(archive).await.map_err(unreadable);
    };
    let (path, folder) = (archive.to_path_buf(), folder.to_path_buf());
    let made = tokio::task::spawn_blocking(move || repack(&path, format, &folder, stop, told));
    let made = made.await.map_err(|error| problem(error.to_string()))?;
    made.map(tokio::fs::File::from_std).map_err(problem)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum AdminUploadStep {
    /// A `.zip` is made of it on this computer.
    Repacking,
    Sending,
}

/// How far a step of an upload is. Once everything is sent the host unpacks it, and it can
/// no longer be cancelled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AdminUploadProgress {
    pub upload_id: String,
    pub step: AdminUploadStep,
    pub done_bytes: u64,
    pub total_bytes: u64,
}

/// The archives somebody chose, and the uploads under way by the id their caller
/// gave them.
pub struct AdminUploads {
    repack_in: PathBuf,
    chosen: Mutex<HashMap<String, PathBuf>>,
    under_way: Mutex<HashMap<String, Arc<Upload>>>,
}

#[derive(Default)]
struct Upload {
    stage: Mutex<Stage>,
    cancelled: CancellationToken,
}

/// The host stages an archive that arrives whole, whatever becomes of its
/// sender. So an upload can be called off for as long as a piece of it is still
/// here, and not after that.
#[derive(Default, Clone, Copy, PartialEq)]
enum Stage {
    #[default]
    Sending,
    AllSent,
    Cancelled,
}

impl Upload {
    fn stage(&self) -> Stage {
        *locked(&self.stage)
    }

    /// Goes on from [`Stage::Sending`], and says where it is then.
    fn go_to(&self, next: Stage) -> Stage {
        let mut stage = locked(&self.stage);
        if *stage == Stage::Sending {
            *stage = next;
        }
        *stage
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl AdminUploads {
    /// `repack_in` is a folder on a disk with room for the largest mod.
    pub fn new(repack_in: PathBuf) -> Self {
        Self {
            repack_in,
            chosen: Mutex::default(),
            under_way: Mutex::default(),
        }
    }

    /// Notes that somebody chose this file. No other is sent, so that whoever
    /// can name a path cannot have any file of this computer uploaded.
    pub fn choose(&self, path: &Path) -> ChosenArchive {
        let archive = ChosenArchive::inspect(path);
        locked(&self.chosen).insert(archive.path.clone(), path.to_path_buf());
        archive
    }

    /// Breaks an upload off, of which the host then keeps nothing. Once all of
    /// it is sent this does nothing, and the upload ends as it would have.
    pub fn cancel(&self, upload_id: &str) {
        let upload = locked(&self.under_way).get(upload_id).cloned();
        if let Some(upload) = upload {
            if upload.go_to(Stage::Cancelled) == Stage::Cancelled {
                upload.cancelled.cancel();
            }
        }
    }

    /// Sends the archive that was chosen as `path` ([`ChosenArchive::path`]) to
    /// be staged as `package_name`, and returns what the host made of it.
    ///
    /// Only [`AdminProblemKind::NoAnswer`] leaves open whether it is staged.
    pub async fn upload(
        &self,
        client: &AdminClient,
        sink: Arc<dyn EventSink>,
        upload_id: &str,
        path: &str,
        package_name: &str,
    ) -> Result<StagedPackage, AdminProblem> {
        let archive = locked(&self.chosen).get(path).cloned();
        let archive = archive.ok_or_else(|| {
            AdminProblem::local("This file was not chosen for an upload. Choose it again.")
        })?;
        self.send_unless_cancelled(
            client,
            sink,
            upload_id,
            &What::Archive(archive),
            package_name,
        )
        .await
    }

    /// Sends a package back to the host it came from, as [`AdminUploads::upload`] does an
    /// archive. Its files are in `files_in`.
    pub(super) async fn send_back(
        &self,
        client: &AdminClient,
        sink: Arc<dyn EventSink>,
        upload_id: &str,
        files_in: PathBuf,
        package: &ManifestPackage,
    ) -> Result<StagedPackage, AdminProblem> {
        let what = What::Package(files_in, Box::new(package.clone()));
        self.send_unless_cancelled(client, sink, upload_id, &what, &package.relative_dir)
            .await
    }

    async fn send_unless_cancelled(
        &self,
        client: &AdminClient,
        sink: Arc<dyn EventSink>,
        upload_id: &str,
        what: &What,
        package_name: &str,
    ) -> Result<StagedPackage, AdminProblem> {
        let upload = Arc::new(Upload::default());
        locked(&self.under_way).insert(upload_id.to_string(), upload.clone());
        let result = tokio::select! {
            result = self.send(client, sink, upload_id, &upload, what, package_name) => result,
            () = upload.cancelled.cancelled() => Err(AdminProblem::new(
                AdminProblemKind::Cancelled,
                "The upload was cancelled.",
            )),
        };
        locked(&self.under_way).remove(upload_id);
        result.map_err(|problem| match (upload.stage(), problem.kind) {
            (Stage::Cancelled, _) => {
                AdminProblem::new(AdminProblemKind::Cancelled, "The upload was cancelled.")
            }
            // The host has not got the whole of it, so it has staged nothing.
            (Stage::Sending, AdminProblemKind::NoAnswer) => {
                AdminProblem::new(AdminProblemKind::Unreachable, problem.message)
            }
            _ => problem,
        })
    }

    async fn send(
        &self,
        client: &AdminClient,
        sink: Arc<dyn EventSink>,
        upload_id: &str,
        upload: &Arc<Upload>,
        what: &What,
        package_name: &str,
    ) -> Result<StagedPackage, AdminProblem> {
        let name = validate_staged_package_name(package_name).map_err(AdminProblem::local)?;
        if let What::Archive(archive) = what {
            archive_problem(archive).map_err(|reason| {
                AdminProblem::local(format!("{}: {reason}", archive.display()))
            })?;
        }

        // A token that is not accepted is found out before gigabytes are sent.
        let _: AdminStatus = client.get("/admin/status").await?.into_success()?.parse()?;

        let progress = |step| Progress {
            sink: sink.clone(),
            upload_id: upload_id.to_string(),
            step,
            told_at: None,
        };
        let mut repacking = progress(AdminUploadStep::Repacking);
        let stop = upload.cancelled.clone();
        let told = move |done, total| repacking.tell(done, total);
        let file = match what {
            What::Archive(archive) => open_for_host(archive, &self.repack_in, stop, told).await?,
            What::Package(files_in, package) => {
                let (files_in, package) = (files_in.clone(), package.clone());
                let folder = self.repack_in.clone();
                let packed = tokio::task::spawn_blocking(move || {
                    pack(&files_in, &package, &folder, stop, told)
                });
                let packed = packed.await.unwrap_or_else(|error| Err(error.to_string()));
                let problem = |reason| AdminProblem::local(format!("{name}: {reason}"));
                tokio::fs::File::from_std(packed.map_err(problem)?)
            }
        };

        let mut sending = progress(AdminUploadStep::Sending);
        let upload = upload.clone();
        let on_piece = move |sent: u64, total: u64| {
            if sent >= total && upload.go_to(Stage::AllSent) == Stage::Cancelled {
                return Err(std::io::Error::other("cancelled"));
            }
            sending.tell(sent, total);
            Ok(())
        };
        let staged: StagedPackage = client
            .put_file(&format!("/admin/packages/{name}"), file, on_piece)
            .await?
            .into_success()?
            .parse()?;
        with_clean_names(&staged)
            .map_err(|error| AdminProblem::new(AdminProblemKind::HostFailed, error))
    }
}

/// What is sent.
enum What {
    Archive(PathBuf),
    /// Files that the host had, and the folder they are in here.
    Package(PathBuf, Box<ManifestPackage>),
}

struct Progress {
    sink: Arc<dyn EventSink>,
    upload_id: String,
    step: AdminUploadStep,
    told_at: Option<Instant>,
}

impl Progress {
    fn tell(&mut self, done_bytes: u64, total_bytes: u64) {
        let recently = self
            .told_at
            .is_some_and(|at| at.elapsed() < PROGRESS_INTERVAL);
        if recently && done_bytes < total_bytes {
            return;
        }
        self.told_at = Some(Instant::now());
        emit_event(
            &*self.sink,
            ADMIN_UPLOAD_EVENT,
            &AdminUploadProgress {
                upload_id: self.upload_id.clone(),
                step: self.step,
                done_bytes,
                total_bytes,
            },
        );
    }
}
