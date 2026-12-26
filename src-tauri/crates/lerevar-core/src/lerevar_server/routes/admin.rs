//! The `/admin` route group: bearer authentication, a capability guard, and
//! the co-admin read and write routes.
//!
//! Two layers, in this order for every request under `/admin`:
//!
//! 1. [`authenticate`] — reads `Authorization: Bearer <token>`, re-reads
//!    `admins.json` ([`ServerContext::admins_file`]), and either rejects (401) or puts
//!    an [`AdminIdentity`] in the request extensions. Whatever the inner
//!    layers decide, it then writes one audit line through the `EventSink`,
//!    also when the caller has gone by then.
//! 2. A per-route capability guard — the route names the [`Capability`] it
//!    needs; a role that does not grant it gets 403. No handler ever asks
//!    whether the caller "is an admin".
//!
//! The store is re-read per request rather than cached: `lerevar-host admin
//! add` and `admin revoke` then take effect against a running daemon with no
//! reload signal, and the file is a few hundred bytes.
//!
//! Tokens are never logged, in any branch.
//!
//! **Stage, then apply.** Every write route except `POST /admin/apply`,
//! `POST /admin/restart` and `/admin/download-page` edits the staging area under
//! `<data dir>/.lerevar/staging/` and nothing else (`crate::admin::staging`);
//! apply is the one call that rewrites `data/`, `load-order.json` and
//! `manifest.json`, and it re-activates hosting so the served manifest and the
//! file cache are the new ones. Restart touches no files at all: it replaces
//! the TES3MP process so the applied plugin list finally takes effect
//! (`crate::game_server`). The download page is told to players at once: it
//! changes no file of theirs, so there is nothing to stage. Apply and restart
//! run on a blocking thread — apply hashes the whole data directory, restart
//! waits for the game port to be released — and every write route serializes on
//! [`ServerContext::admin_write_lock`], which those two take without waiting so
//! a second concurrent one is a `409` rather than a queue.
//!
//! **A request that has begun is finished** ([`to_the_end`]), whether or not
//! its caller waits. The write lock is then held for as long as the files are
//! being changed.
//!
//! **Two co-admins at once.** The load order is posted whole, and an apply or a
//! discard takes whatever is staged. A caller that says which state it read
//! ([`EXPECTED_REVISION_HEADER`]) gets a `412` when that state is gone. One that names only
//! the last apply ([`EXPECTED_APPLY_HEADER`]) gets it after another one.

use std::collections::BTreeSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::body::{Body, BodyDataStream, Bytes};
use axum::extract::{Extension, OriginalUri, Path as AxumPath, Request, State};
use axum::http::{
    header::{AUTHORIZATION, CONTENT_LENGTH},
    HeaderMap, StatusCode,
};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use futures_util::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use crate::admin::apply::last_apply;
use crate::admin::staging::{
    available_package_names, clear_staging, clear_unrecorded, data_package_names, load_pending,
    save_pending, says_the_same, staged_archive_path, staged_package_dir, staging_dir, uploads_dir,
    validate_pending_load_order, validate_staged_package_name,
};
use crate::admin::upload::not_applied_bytes;
use crate::admin::{
    admins_file_path, build_admin_status, current_revision, execute_apply,
    instance_name_for_rebuild, read_admins, read_load_order, read_pending, role_grants,
    stage_uploaded_archive, ApplyPlan, Capability, NotStaged, UploadLimits, ADMIN_APPLY_EVENT,
    ADMIN_DOWNLOAD_PAGE_EVENT, ADMIN_REQUEST_EVENT, ADMIN_RESTART_EVENT, APPLY_ID_HEADER,
    EXPECTED_APPLY_HEADER, EXPECTED_REVISION_HEADER,
};
use crate::disk_room::{is_full, NoRoom, LOOK_EVERY};
use crate::game_server::{self, StartError};
use crate::instance_data::{load_load_order, LoadOrder};
use crate::lerevar_server::state::ServerContext;
use crate::process_manager::ProcessRole;
use crate::reporter::emit_event;
use crate::runtime::{advertised_download_page, save_download_page, DownloadPage, RuntimeHint};
use crate::sync_host::{activate_hosting, NOT_HOSTING};

use super::sync::{hosting_runtime_hint, hosting_tes3mp_build, password_required, ManifestSummary};

/// The largest archive `PUT /admin/packages/{name}` takes. 4 GiB is above the
/// largest Morrowind package anyone ships (Tamriel Rebuilt is ~2 GiB unpacked)
/// and still a real ceiling. It bounds the bytes of one upload. How many arrive at
/// once and what they unpack to is bounded by [`crate::admin::UploadLimits`].
///
/// [`receive_upload`] holds to it itself. axum's own body limit does not reach
/// a handler that takes the raw `Body`, neither its 2 MiB default nor a
/// `DefaultBodyLimit` layer.
pub const MAX_PACKAGE_UPLOAD_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// The authenticated caller, put in the request extensions by
/// [`authenticate`] for the capability guard and the handlers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminIdentity {
    pub name: String,
    pub role: String,
}

/// Audit payload for one authenticated `/admin` request. Emitted after the
/// response is known, so `status` records what the caller actually got —
/// including a 403 from the capability guard — and `error` why, which a caller
/// who has gone does not get to read.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminRequestEvent {
    admin: String,
    role: String,
    method: String,
    path: String,
    status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// The reason in an [`error_response`], kept on the response for the audit line.
#[derive(Clone)]
struct RefusalReason(String);

/// A reason may repeat what the caller sent, at any length.
const MAX_LOGGED_REASON: usize = 600;

#[derive(Serialize)]
struct AdminErrorBody {
    error: String,
}

pub(super) fn error_response(status: StatusCode, message: impl Into<String>) -> Response {
    let error: String = message.into();
    let logged = RefusalReason(error.chars().take(MAX_LOGGED_REASON).collect());
    (status, Extension(logged), Json(AdminErrorBody { error })).into_response()
}

/// The `/admin` group. Takes the context by value rather than through
/// `with_state` alone because [`authenticate`] is a `from_fn_with_state`
/// layer, which needs the state at construction time.
pub fn router(ctx: Arc<ServerContext>) -> Router {
    Router::new()
        .route(
            "/admin/status",
            get(admin_status).route_layer(middleware::from_fn_with_state(
                Capability::Status,
                require_capability,
            )),
        )
        .route(
            "/admin/load-order",
            get(get_load_order)
                .post(set_load_order)
                .route_layer(middleware::from_fn_with_state(
                    Capability::Stage,
                    require_capability,
                )),
        )
        .route(
            "/admin/discard",
            post(discard_pending).route_layer(middleware::from_fn_with_state(
                Capability::Stage,
                require_capability,
            )),
        )
        .route(
            "/admin/apply",
            post(apply).route_layer(middleware::from_fn_with_state(
                Capability::Apply,
                require_capability,
            )),
        )
        .route(
            "/admin/restart",
            post(restart).route_layer(middleware::from_fn_with_state(
                Capability::Restart,
                require_capability,
            )),
        )
        .route(
            "/admin/download-page",
            post(set_download_page)
                .delete(remove_download_page)
                .route_layer(middleware::from_fn_with_state(
                    Capability::Settings,
                    require_capability,
                )),
        )
        .route(
            "/admin/packages/{name}",
            put(upload_package)
                .delete(delete_package)
                .route_layer(middleware::from_fn_with_state(
                    Capability::Stage,
                    require_capability,
                )),
        )
        .route(
            "/admin/packages/{name}/keep",
            post(keep_package).route_layer(middleware::from_fn_with_state(
                Capability::Stage,
                require_capability,
            )),
        )
        .layer(middleware::from_fn_with_state(ctx.clone(), authenticate))
        .with_state(ctx)
}

/// `Authorization: Bearer <token>`, or `None` when the header is missing,
/// unreadable, not a bearer, or empty. The scheme is matched
/// case-insensitively (RFC 7235); the token is not.
fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then(|| token.to_string())
}

/// Where this host's co-admins are listed. The sync-host lock is never held
/// across an await.
///
/// The error is the ingredients of a response rather than a built one, so the
/// happy path does not carry an axum `Response` around in a `Result`.
fn admins_file(ctx: &ServerContext) -> Result<PathBuf, (StatusCode, &'static str)> {
    if let Some(file) = &ctx.admins_file {
        return Ok(file.clone());
    }
    let host = ctx
        .sync_host
        .lock()
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Sync host lock poisoned"))?;
    let data_dir = host
        .hosting_data_dir
        .as_deref()
        .ok_or((StatusCode::SERVICE_UNAVAILABLE, NOT_HOSTING))?;
    Ok(admins_file_path(data_dir))
}

/// The hosted instance, cloned out from under the sync-host mutex in one
/// take. The lock is never held across an await.
pub(super) struct Hosted {
    instance_id: String,
    pub(super) instance_root: PathBuf,
    pub(super) data_dir: PathBuf,
    sync_password: String,
    /// What players are told that it is called, where the manifest does not say it.
    name: Option<String>,
}

pub(super) fn hosted_instance(ctx: &ServerContext) -> Result<Hosted, (StatusCode, &'static str)> {
    let host = ctx
        .sync_host
        .lock()
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Sync host lock poisoned"))?;

    let unavailable = (StatusCode::SERVICE_UNAVAILABLE, NOT_HOSTING);
    Ok(Hosted {
        instance_id: host.hosting_instance_id.clone().ok_or(unavailable)?,
        instance_root: host.hosting_instance_root.clone().ok_or(unavailable)?,
        data_dir: host.hosting_data_dir.clone().ok_or(unavailable)?,
        // An instance with no password hosts openly; that is a valid state,
        // not a missing one.
        sync_password: host.hosting_sync_password.clone().unwrap_or_default(),
        name: host.hosting_name.clone(),
    })
}

/// A failure from blocking admin work, carrying the status it deserves.
///
/// Core returns `String` errors, which all mean "the host could not do it"
/// (500); the cases that are the *caller's* fault — a body that is not an
/// archive, a load order naming a package that does not exist — are built
/// with [`AdminError::bad_request`] so the client is told so.
pub(super) struct AdminError {
    status: StatusCode,
    message: String,
}

impl AdminError {
    pub(super) fn into_response(self) -> Response {
        error_response(self.status, self.message)
    }

    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }
}

impl From<NoRoom> for AdminError {
    fn from(refused: NoRoom) -> Self {
        Self {
            status: match refused.disk_is_full {
                true => StatusCode::INSUFFICIENT_STORAGE,
                false => StatusCode::PAYLOAD_TOO_LARGE,
            },
            message: refused.why,
        }
    }
}

impl From<NotStaged> for AdminError {
    fn from(error: NotStaged) -> Self {
        match error {
            NotStaged::NoRoom(refused) => refused.into(),
            // A body that is not a readable archive is the client's mistake.
            NotStaged::Refused(reason) => Self::bad_request(reason),
        }
    }
}

impl From<String> for AdminError {
    fn from(message: String) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message,
        }
    }
}

/// Runs blocking filesystem work off the runtime thread, folding a panicked
/// or cancelled task into the same error type the work itself returns.
pub(super) async fn blocking<T, F>(work: F) -> Result<T, AdminError>
where
    F: FnOnce() -> Result<T, AdminError> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result,
        Err(error) => Err(format!("Admin task failed: {error}").into()),
    }
}

/// Runs `work` whether or not the caller waits for it. The server drops a
/// handler whose connection is gone, and with it the write lock, while what the
/// handler started on a blocking thread goes on. A change that has begun must
/// also not stop halfway because a co-admin closed the app or a proxy gave up.
/// An upload whose caller goes ends on its own, since its body does.
async fn to_the_end(work: impl Future<Output = Response> + Send + 'static) -> Response {
    tokio::spawn(work).await.unwrap_or_else(|error| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Admin task failed: {error}"),
        )
    })
}

pub(super) type WriteLock<'a> = tokio::sync::MutexGuard<'a, ()>;

/// Waits for its turn to change the server's files. The server may have been
/// removed meanwhile, and another may have its folder by then.
pub(super) async fn write_lock(ctx: &ServerContext) -> Result<WriteLock<'_>, (StatusCode, String)> {
    unless_gone(ctx, ctx.admin_write_lock.lock().await)
}

/// The same for whoever is not to wait, and is told `busy` instead.
fn write_lock_now<'a>(
    ctx: &'a ServerContext,
    busy: &str,
) -> Result<WriteLock<'a>, (StatusCode, String)> {
    let lock = ctx.admin_write_lock.try_lock();
    unless_gone(
        ctx,
        lock.map_err(|_| (StatusCode::CONFLICT, busy.to_string()))?,
    )
}

fn unless_gone<'a>(
    ctx: &ServerContext,
    lock: WriteLock<'a>,
) -> Result<WriteLock<'a>, (StatusCode, String)> {
    if ctx.is_gone() {
        return Err((
            StatusCode::NOT_FOUND,
            "This server has been removed. Nothing was changed.".to_string(),
        ));
    }
    Ok(lock)
}

fn pending_response(data_dir: &Path) -> Response {
    Json(read_pending(data_dir)).into_response()
}

/// Refuses a change that its caller based on a state which is gone, so that
/// two co-admins do not undo each other's work unseen. Call it with the write
/// lock held. A caller that names no state is taken as it comes.
fn refuse_outdated(headers: &HeaderMap, data_dir: &Path) -> Result<(), (StatusCode, String)> {
    if let Some(expected) = headers.get(EXPECTED_APPLY_HEADER) {
        let last = last_apply(data_dir).unwrap_or_default();
        if expected.as_bytes() != last.as_bytes() {
            return Err((
                StatusCode::PRECONDITION_FAILED,
                "Something else has been applied since you last read what is on the server. \
                 Nothing was done. Read it again first"
                    .to_string(),
            ));
        }
    }
    let Some(expected) = headers.get(EXPECTED_REVISION_HEADER) else {
        return Ok(());
    };
    let revision =
        current_revision(data_dir).map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?;
    if expected.as_bytes() == revision.as_bytes() {
        return Ok(());
    }
    Err((
        StatusCode::PRECONDITION_FAILED,
        "The staged changes or the load order are not the ones you last read; somebody has \
         changed them since. Nothing was done. Read them again first"
            .to_string(),
    ))
}

pub(super) async fn authenticate(
    State(ctx): State<Arc<ServerContext>>,
    // With the server's name, on a host that has several.
    OriginalUri(asked): OriginalUri,
    mut request: Request,
    next: Next,
) -> Response {
    let method = request.method().clone();
    let path = asked.path().to_string();
    let label = &ctx.log_label;

    let Some(token) = bearer_token(request.headers()) else {
        log::warn!("{label}{method} {path}: rejected, no admin bearer token");
        return error_response(
            StatusCode::UNAUTHORIZED,
            "An admin bearer token is required: Authorization: Bearer <token>",
        );
    };

    let admins_file = match admins_file(&ctx) {
        Ok(file) => file,
        Err((status, message)) => return error_response(status, message),
    };

    let store = match read_admins(&admins_file) {
        Ok(store) => store,
        Err(error) => {
            log::error!("{label}{method} {path}: cannot read the admin store: {error}");
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The admin store could not be read",
            );
        }
    };

    let Some(identity) = store.authenticate(&token).map(|record| AdminIdentity {
        name: record.name.clone(),
        role: record.role.clone(),
    }) else {
        // Never the token, not even truncated.
        log::warn!("{label}{method} {path}: rejected, admin token not recognised");
        return error_response(StatusCode::UNAUTHORIZED, "Unrecognised admin token");
    };

    request.extensions_mut().insert(identity.clone());
    to_the_end(async move {
        let response = next.run(request).await;
        let reason = response.extensions().get::<RefusalReason>();
        emit_event(
            &*ctx.sink,
            ADMIN_REQUEST_EVENT,
            &AdminRequestEvent {
                admin: identity.name,
                role: identity.role,
                method: method.to_string(),
                path,
                status: response.status().as_u16(),
                error: reason.map(|reason| reason.0.clone()),
            },
        );
        response
    })
    .await
}

/// Per-route guard: the caller authenticated, but does their role grant this?
pub(super) async fn require_capability(
    State(required): State<Capability>,
    request: Request,
    next: Next,
) -> Response {
    let Some(identity) = request.extensions().get::<AdminIdentity>().cloned() else {
        // Unreachable while `authenticate` wraps this layer; a 500 rather than
        // an open door if that wiring is ever changed.
        log::error!("capability guard ran without an authenticated identity");
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Admin identity missing from the request",
        );
    };

    if !role_grants(&identity.role, required) {
        return error_response(
            StatusCode::FORBIDDEN,
            format!(
                "Role \"{}\" does not grant the \"{required}\" capability",
                identity.role
            ),
        );
    }

    next.run(request).await
}

async fn admin_status(State(ctx): State<Arc<ServerContext>>) -> Response {
    let (instance_id, data_dir, name) = match ctx.sync_host.lock() {
        Ok(host) => (
            host.hosting_instance_id.clone(),
            host.hosting_data_dir.clone(),
            host.hosting_name.clone(),
        ),
        Err(_) => {
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Sync host lock poisoned")
        }
    };

    // Only the embedder that owns the TES3MP child can answer these; a lock
    // error there is "cannot tell", which is what `null` means.
    let supervised = match (ctx.process_manager.as_ref(), instance_id.as_deref()) {
        (Some(manager), Some(id)) => Some((manager, id)),
        _ => None,
    };
    let tes3mp_server_running =
        supervised.and_then(|(manager, id)| manager.is_running(id, ProcessRole::Server).ok());
    // Only meaningful for a server that is up: the manager keeps an exited
    // child's entry around until its watcher reaps it, and a launch time for a
    // process that is gone would read as uptime it does not have.
    let tes3mp_server_started_at = supervised
        .filter(|_| tes3mp_server_running == Some(true))
        .and_then(|(manager, id)| manager.started_at(id, ProcessRole::Server).ok().flatten())
        .map(|started| started.to_rfc3339());
    let tes3mp_server_down = (tes3mp_server_running == Some(false))
        .then(|| ctx.game_server.down())
        .flatten();

    let mut status = build_admin_status(
        instance_id,
        data_dir.as_deref(),
        tes3mp_server_running,
        tes3mp_server_started_at,
        tes3mp_server_down,
        ctx.tes3mp_plugin_list_stale.load(Ordering::Relaxed),
    );
    status.server_name = ctx.name.clone();
    status.instance_name = name.or(status.instance_name);
    Json(status).into_response()
}

/// `PUT /admin/packages/{name}` — stage an archive as a package.
///
/// The body is the archive itself, raw: no multipart, so a client is one
/// `curl --upload-file` and a server-side upload is one streamed write. It
/// lands in a file of its own, is extracted into `staging/<name>/`, and is
/// recorded in `pending.json`; `data/` is untouched until apply. A name that
/// already exists in `data/` is a replace-at-apply, which the pending set
/// records and `GET /admin/status` reports.
///
/// It is held to the host's [`UploadLimits`] before its first byte, as it arrives, and as it
/// is unpacked.
///
/// An upload that is refused, or that ends before its last byte, changes
/// nothing: no `.part` and no half-extracted tree stays, and what was staged
/// under the name before is still there. One that arrived whole is staged also
/// if its sender is gone by then.
async fn upload_package(
    State(ctx): State<Arc<ServerContext>>,
    Extension(identity): Extension<AdminIdentity>,
    AxumPath(name): AxumPath<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let mut pieces = body.into_data_stream();
    match receive_upload(&ctx, &name, &headers, &mut pieces).await {
        Ok(upload) => stage_received(ctx, identity, &headers, upload).await,
        Err(refused) => {
            tokio::spawn(let_the_sender_read(pieces));
            refused.into_response()
        }
    }
}

/// How long a sender may go on after its upload was refused.
const TIME_TO_READ: Duration = Duration::from_secs(60);

/// Takes in and drops what still comes of an upload that has been refused. A connection
/// that is closed on a sender loses it the answer, and with that the reason.
async fn let_the_sender_read<E>(mut pieces: impl Stream<Item = Result<Bytes, E>> + Unpin) {
    let rest = async { while let Some(Ok(_)) = pieces.next().await {} };
    let _ = tokio::time::timeout(TIME_TO_READ, rest).await;
}

/// An archive that has arrived whole.
struct Upload {
    hosted: Hosted,
    name: String,
    file: ReceivedArchive,
    bytes: u64,
}

async fn receive_upload(
    ctx: &ServerContext,
    name: &str,
    headers: &HeaderMap,
    pieces: &mut BodyDataStream,
) -> Result<Upload, AdminError> {
    let name = validate_staged_package_name(name).map_err(AdminError::bad_request)?;
    let announced = announced_length(headers);
    if announced.is_some_and(|length| length > MAX_PACKAGE_UPLOAD_BYTES) {
        return Err(too_large(MAX_PACKAGE_UPLOAD_BYTES));
    }
    let hosted =
        hosted_instance(ctx).map_err(|(status, message)| AdminError::new(status, message))?;

    // Received before the write lock is taken: gigabytes over a home line take
    // hours, and nobody else could change anything meanwhile.
    let file = ReceivedArchive::create_in(&hosted.data_dir)?;
    let place = Place {
        path: &file.0,
        data_dir: &hosted.data_dir,
        limits: ctx.upload_limits,
        largest: MAX_PACKAGE_UPLOAD_BYTES,
    };
    let bytes = receive(pieces, announced, place).await?;
    if announced.is_some_and(|length| length != bytes) {
        return Err(AdminError::bad_request("The upload did not arrive whole"));
    }
    Ok(Upload {
        hosted,
        name,
        file,
        bytes,
    })
}

/// Makes a staged package of an archive that has arrived whole.
async fn stage_received(
    ctx: Arc<ServerContext>,
    identity: AdminIdentity,
    headers: &HeaderMap,
    upload: Upload,
) -> Response {
    // Serialized with every other admin write: two uploads landing at once
    // would otherwise read and write `pending.json` over each other.
    let _guard = match write_lock(&ctx).await {
        Ok(guard) => guard,
        Err((status, message)) => return error_response(status, message),
    };
    // Now, since others may do much while an upload arrives.
    if let Err((status, message)) = refuse_outdated(headers, &upload.hosted.data_dir) {
        return error_response(status, message);
    }

    let limits = ctx.upload_limits;
    let staged = blocking(move || -> Result<_, AdminError> {
        let (data_dir, name) = (&upload.hosted.data_dir, &upload.name);
        let archive = staged_archive_path(data_dir, name);
        let staging = staging_dir(data_dir);
        let mut pending = load_pending(data_dir)?;
        clear_unrecorded(data_dir, &pending);
        std::fs::create_dir_all(&staging)
            .map_err(|error| format!("Failed to create {}: {error}", staging.display()))?;
        std::fs::rename(&upload.file.0, &archive)
            .map_err(|error| format!("Failed to move the upload into staging: {error}"))?;
        let replaces_existing = data_package_names(data_dir)?
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(name));
        let staged = stage_uploaded_archive(
            data_dir,
            name,
            upload.bytes,
            replaces_existing,
            &identity.name,
            &limits,
        )?;
        pending.upsert_staged(staged.clone());
        save_pending(data_dir, &pending)?;
        Ok(staged)
    })
    .await;

    match staged {
        Ok(staged) => Json(staged).into_response(),
        Err(error) => error.into_response(),
    }
}

/// The file an upload arrives in, `<data dir>/.lerevar/uploads/<id>.part`. The
/// file goes with this value, also when the sender hangs up.
struct ReceivedArchive(PathBuf);

/// How long the next piece of an upload may take. A sender that is gone without a word, or
/// means harm, would otherwise take up room for ever.
const LONGEST_SILENCE: Duration = Duration::from_secs(10 * 60);

/// The names of the files that uploads arrive in now. Any other was left behind by a host
/// that was stopped, and would count as an upload on its way.
static ARRIVING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn arriving() -> MutexGuard<'static, BTreeSet<String>> {
    ARRIVING.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ReceivedArchive {
    fn create_in(data_dir: &Path) -> Result<Self, String> {
        let dir = uploads_dir(data_dir);
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("Failed to create {}: {error}", dir.display()))?;
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if !arriving().contains(&*entry.file_name().to_string_lossy()) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        let name = format!("{}.part", Uuid::new_v4());
        let path = dir.join(&name);
        // Before there is a file.
        arriving().insert(name);
        Ok(Self(path))
    }
}

impl Drop for ReceivedArchive {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let name = self.0.file_name().unwrap_or_default().to_string_lossy();
        arriving().remove(&*name);
    }
}

fn announced_length(headers: &HeaderMap) -> Option<u64> {
    headers.get(CONTENT_LENGTH)?.to_str().ok()?.parse().ok()
}

fn too_large(limit: u64) -> AdminError {
    AdminError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        format!("The archive is larger than this host takes, which is {limit} bytes"),
    )
}

/// Where an upload is written, and what it is held to.
#[derive(Clone, Copy)]
struct Place<'a> {
    path: &'a Path,
    data_dir: &'a Path,
    limits: UploadLimits,
    /// The most that one archive can have.
    largest: u64,
}

impl Place<'_> {
    /// Looks at what is there beside this upload, of which `bytes` are known.
    fn refuse_beside_others(&self, bytes: u64) -> Result<(), AdminError> {
        let others = not_applied_bytes(self.data_dir, Some(self.path))?;
        Ok(self.limits.refuse_over(others, bytes)?)
    }
}

/// Streams a request body to its place, returning the bytes written, and stops at
/// the first piece that goes over a limit: a body need not announce its length.
/// The caller removes the file on failure.
async fn receive<E: std::fmt::Display>(
    pieces: &mut (impl Stream<Item = Result<Bytes, E>> + Unpin),
    announced: Option<u64>,
    place: Place<'_>,
) -> Result<u64, AdminError> {
    let path = place.path;
    let not_written = |error: std::io::Error| match is_full(&error) {
        true => AdminError::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "The host's disk is full, so it cannot take this upload.",
        ),
        false => format!("Failed to write {}: {error}", path.display()).into(),
    };
    let mut file = tokio::fs::File::create(path).await.map_err(not_written)?;
    let announced = announced.unwrap_or(0);
    // Others that arrive meanwhile see how large this one will be. Elsewhere it would take
    // that room at once, and they see how large it is.
    if cfg!(unix) {
        let _ = file.set_len(announced).await;
    }
    let mut room = place
        .limits
        .room_on_disk(path.parent().unwrap_or(place.data_dir));
    place.refuse_beside_others(announced)?;
    // The archive, and at least as much again for what is in it.
    room.refuse_without(announced.saturating_mul(2))?;

    let mut written = 0u64;
    let mut looked_at = 0;
    loop {
        let piece = tokio::time::timeout(LONGEST_SILENCE, pieces.next()).await;
        let piece = piece.map_err(|_| {
            AdminError::new(
                StatusCode::REQUEST_TIMEOUT,
                "Nothing more of the upload arrived for ten minutes",
            )
        })?;
        let Some(piece) = piece else {
            break;
        };
        let piece = piece.map_err(|error| {
            AdminError::bad_request(format!("Failed to read the upload body: {error}"))
        })?;
        written = written.saturating_add(piece.len() as u64);
        if written > place.largest {
            return Err(too_large(place.largest));
        }
        if written - looked_at >= LOOK_EVERY {
            looked_at = written;
            place.refuse_beside_others(announced.max(written))?;
            let to_come = announced.saturating_sub(written);
            room.refuse_without(to_come.saturating_add(announced.max(written)))?;
        }
        file.write_all(&piece).await.map_err(not_written)?;
        room.wrote(piece.len() as u64);
    }
    file.flush().await.map_err(not_written)?;
    // What did not announce itself may be over it by the last pieces.
    place.refuse_beside_others(written)?;
    Ok(written)
}

/// `DELETE /admin/packages/{name}`.
///
/// A staged package is simply dropped from staging — the upload never
/// happened. A package in `data/` is marked for removal, and apply is what
/// deletes it. A name that is neither is a `404`. Which of the two it is may
/// change while a co-admin looks at it, so this takes a revision as well.
async fn delete_package(
    State(ctx): State<Arc<ServerContext>>,
    AxumPath(name): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let name = match validate_staged_package_name(&name) {
        Ok(name) => name,
        Err(reason) => return error_response(StatusCode::BAD_REQUEST, reason),
    };

    let hosted = match hosted_instance(&ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };

    let _guard = match write_lock(&ctx).await {
        Ok(guard) => guard,
        Err((status, message)) => return error_response(status, message),
    };
    if let Err((status, message)) = refuse_outdated(&headers, &hosted.data_dir) {
        return error_response(status, message);
    }

    let data_dir = hosted.data_dir.clone();
    let target = name.clone();
    let found = blocking(move || -> Result<bool, AdminError> {
        let mut pending = load_pending(&data_dir)?;
        if let Some(taken_back) = pending.remove_staged(&target) {
            // The record first: files without one are in nobody's way.
            save_pending(&data_dir, &pending)?;
            let staged = staged_package_dir(&data_dir, &taken_back.name);
            if let Err(error) = std::fs::remove_dir_all(&staged) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    return Err(format!("Failed to delete {}: {error}", staged.display()).into());
                }
            }
            return Ok(true);
        }

        let Some(existing) = data_package_names(&data_dir)?
            .into_iter()
            .find(|existing| existing.eq_ignore_ascii_case(&target))
        else {
            return Ok(false);
        };
        pending.mark_removal(&existing);
        save_pending(&data_dir, &pending)?;
        Ok(true)
    })
    .await;

    match found {
        Ok(true) => pending_response(&hosted.data_dir),
        Ok(false) => error_response(
            StatusCode::NOT_FOUND,
            format!("No package \"{name}\" in the data directory or in staging"),
        ),
        Err(error) => error.into_response(),
    }
}

/// `POST /admin/packages/{name}/keep` — takes back that a package in `data/` is marked for
/// removal, and leaves everything else that is staged as it is.
async fn keep_package(
    State(ctx): State<Arc<ServerContext>>,
    AxumPath(name): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let hosted = match hosted_instance(&ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };

    let _guard = match write_lock(&ctx).await {
        Ok(guard) => guard,
        Err((status, message)) => return error_response(status, message),
    };
    if let Err((status, message)) = refuse_outdated(&headers, &hosted.data_dir) {
        return error_response(status, message);
    }

    let (data_dir, target) = (hosted.data_dir.clone(), name.clone());
    let kept = blocking(move || -> Result<bool, AdminError> {
        let mut pending = load_pending(&data_dir)?;
        let is_there = |name: &String| data_dir.join(name).is_dir();
        let mut marked = pending.removals.iter();
        if marked.any(|name| name.eq_ignore_ascii_case(&target) && !is_there(name)) {
            return Err(AdminError::new(
                StatusCode::CONFLICT,
                format!(
                    "An apply that stopped halfway has already deleted {target}. Apply again to \
                     finish it."
                ),
            ));
        }
        let was_marked = pending.unmark_removal(&target);
        if was_marked {
            save_pending(&data_dir, &pending)?;
        }
        Ok(was_marked)
    })
    .await;

    match kept {
        Ok(true) => pending_response(&hosted.data_dir),
        Ok(false) => error_response(
            StatusCode::NOT_FOUND,
            format!("\"{name}\" is not marked for removal"),
        ),
        Err(error) => error.into_response(),
    }
}

async fn get_load_order(State(ctx): State<Arc<ServerContext>>) -> Response {
    let hosted = match hosted_instance(&ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };

    let data_dir = hosted.data_dir.clone();
    match blocking(move || Ok(read_load_order(&data_dir)?)).await {
        Ok(view) => Json(view).into_response(),
        Err(error) => error.into_response(),
    }
}

/// `POST /admin/load-order` — stage a load order.
///
/// The body is exactly the document the desktop app saves and the daemon
/// reads, so the rules are the same file's rules; on top of them, an entry
/// may name a staged package but not a package that will exist nowhere after
/// apply. Nothing is written to `load-order.json` until apply.
async fn set_load_order(
    State(ctx): State<Arc<ServerContext>>,
    headers: HeaderMap,
    Json(load_order): Json<LoadOrder>,
) -> Response {
    let hosted = match hosted_instance(&ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };

    let _guard = match write_lock(&ctx).await {
        Ok(guard) => guard,
        Err((status, message)) => return error_response(status, message),
    };
    if let Err((status, message)) = refuse_outdated(&headers, &hosted.data_dir) {
        return error_response(status, message);
    }

    let data_dir = hosted.data_dir.clone();
    let stored = blocking(move || -> Result<(), AdminError> {
        let mut pending = load_pending(&data_dir)?;
        let available = available_package_names(&data_dir, &pending)?;
        validate_pending_load_order(&load_order, &available).map_err(AdminError::bad_request)?;
        let changes_nothing = says_the_same(&load_order, &load_load_order(&data_dir)?);
        pending.load_order = (!changes_nothing).then_some(load_order);
        save_pending(&data_dir, &pending)?;
        Ok(())
    })
    .await;

    match stored {
        Ok(()) => pending_response(&hosted.data_dir),
        Err(error) => error.into_response(),
    }
}

/// `POST /admin/discard` — throw the whole pending set away.
async fn discard_pending(State(ctx): State<Arc<ServerContext>>, headers: HeaderMap) -> Response {
    let hosted = match hosted_instance(&ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };

    let _guard = match write_lock(&ctx).await {
        Ok(guard) => guard,
        Err((status, message)) => return error_response(status, message),
    };
    if let Err((status, message)) = refuse_outdated(&headers, &hosted.data_dir) {
        return error_response(status, message);
    }

    let data_dir = hosted.data_dir.clone();
    match blocking(move || Ok(clear_staging(&data_dir)?)).await {
        Ok(()) => pending_response(&hosted.data_dir),
        Err(error) => error.into_response(),
    }
}

/// The address goes in the journal, since the audit line of the request says
/// only that a co-admin changed it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminDownloadPageEvent {
    admin: String,
    download_page: Option<DownloadPage>,
}

#[derive(Deserialize)]
struct DownloadPageRequest {
    address: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DownloadPageResponse {
    tes3mp_download_page: Option<DownloadPage>,
}

/// `POST /admin/download-page` — point players to the page this server's
/// TES3MP can be downloaded from.
async fn set_download_page(
    State(ctx): State<Arc<ServerContext>>,
    Extension(identity): Extension<AdminIdentity>,
    Json(request): Json<DownloadPageRequest>,
) -> Response {
    match DownloadPage::parse(&request.address) {
        Ok(page) => change_download_page(&ctx, identity, Some(page)).await,
        Err(reason) => error_response(StatusCode::BAD_REQUEST, reason),
    }
}

/// `DELETE /admin/download-page` — point players nowhere.
async fn remove_download_page(
    State(ctx): State<Arc<ServerContext>>,
    Extension(identity): Extension<AdminIdentity>,
) -> Response {
    change_download_page(&ctx, identity, None).await
}

async fn change_download_page(
    ctx: &ServerContext,
    identity: AdminIdentity,
    page: Option<DownloadPage>,
) -> Response {
    let hosted = match hosted_instance(ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };

    let _guard = match write_lock(ctx).await {
        Ok(guard) => guard,
        Err((status, message)) => return error_response(status, message),
    };

    let stored = page.clone();
    if let Err(error) =
        blocking(move || Ok(save_download_page(&hosted.data_dir, stored.as_ref())?)).await
    {
        return error.into_response();
    }
    emit_event(
        &*ctx.sink,
        ADMIN_DOWNLOAD_PAGE_EVENT,
        &AdminDownloadPageEvent {
            admin: identity.name,
            download_page: page.clone(),
        },
    );
    Json(DownloadPageResponse {
        tes3mp_download_page: page,
    })
    .into_response()
}

/// Payload of the one event an apply emits, so the daemon's journal records
/// what changed and — the part an operator has to act on — that the running
/// TES3MP server is now behind the manifest.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminApplyEvent {
    admin: String,
    installed: Vec<String>,
    removed: Vec<String>,
    wrote_load_order: bool,
    package_count: u32,
    tes3mp_plugin_list_stale: bool,
}

/// `POST /admin/apply` — the approval step.
///
/// Serialized behind the server's admin write lock, taken without waiting so
/// a second apply is a `409` instead of a queue. The body of the work runs on
/// a blocking thread (a manifest rebuild hashes every enabled package), and
/// hosting is re-activated afterwards so the manifest cache is dropped and
/// clients are served the new one.
///
/// Applying with nothing pending is a `200` that still rebuilds — the way to
/// regenerate a manifest after editing files on the host by hand.
async fn apply(
    State(ctx): State<Arc<ServerContext>>,
    Extension(identity): Extension<AdminIdentity>,
    headers: HeaderMap,
) -> Response {
    let _guard = match write_lock_now(
        &ctx,
        "Another admin change is already being applied; try again when it finishes",
    ) {
        Ok(guard) => guard,
        Err((status, message)) => return error_response(status, message),
    };

    let hosted = match hosted_instance(&ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };
    if let Err((status, message)) = refuse_outdated(&headers, &hosted.data_dir) {
        return error_response(status, message);
    }
    let runtime_hint = match hosting_runtime_hint(&ctx) {
        Ok(hint) => hint,
        Err((status, message)) => return error_response(status, message),
    };

    let given = headers.get(APPLY_ID_HEADER).and_then(|id| id.to_str().ok());
    let apply_id = given
        .and_then(|id| Uuid::parse_str(id).ok())
        .unwrap_or_else(Uuid::new_v4)
        .to_string();
    let instance_id = hosted.instance_id.clone();
    let instance_root = hosted.instance_root.clone();
    let data_dir = hosted.data_dir.clone();
    let instance_name = hosted.name.clone();
    let outcome = blocking(move || {
        let instance_name =
            instance_name.unwrap_or_else(|| instance_name_for_rebuild(&data_dir, &instance_id));
        Ok(execute_apply(
            &instance_id,
            &instance_name,
            &instance_root,
            &data_dir,
            &apply_id,
        )?)
    })
    .await;
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => return error.into_response(),
    };

    let activated = blocking({
        let ctx = Arc::clone(&ctx);
        let runtime_hint = runtime_hint.clone();
        move || Ok(serve_applied(&ctx, runtime_hint)?)
    })
    .await;
    let stale = match activated {
        Ok(stale) => stale,
        Err(error) => {
            return error_response(
                error.status,
                format!(
                    "Applied, but re-activating hosting failed: {}",
                    error.message
                ),
            )
        }
    };
    if stale {
        log::warn!(
            "{}Applied {} staged package(s) and {} removal(s) for \"{}\": the running TES3MP \
             server still enforces the old plugin list until it is restarted",
            ctx.log_label,
            outcome.plan.installs.len(),
            outcome.plan.removals.len(),
            hosted.instance_id
        );
    }

    emit_event(
        &*ctx.sink,
        ADMIN_APPLY_EVENT,
        &AdminApplyEvent {
            admin: identity.name,
            installed: plan_names(&outcome.plan),
            removed: outcome.plan.removals.clone(),
            wrote_load_order: outcome.plan.writes_load_order,
            package_count: outcome.manifest.packages.len() as u32,
            tes3mp_plugin_list_stale: stale,
        },
    );

    let password_required = match password_required(&ctx) {
        Ok(required) => required,
        Err((status, message)) => return error_response(status, message),
    };
    let tes3mp_build = match hosting_tes3mp_build(&ctx) {
        Ok(build) => build,
        Err((status, message)) => return error_response(status, message),
    };

    Json(ManifestSummary::of(
        &outcome.manifest,
        password_required,
        runtime_hint,
        tes3mp_build,
        advertised_download_page(&hosted.data_dir),
    ))
    .into_response()
}

/// Has players served what an apply has put on disk. Returns whether the game
/// server runs with the plugin list from before.
///
/// The host may start a dead game server at any moment, which reads that list
/// and sets the sync password. So this waits for such a start to end, and takes
/// the password from after it.
fn serve_applied(ctx: &ServerContext, runtime_hint: Option<RuntimeHint>) -> Result<bool, String> {
    let _held = ctx.game_server.hold();
    let hosted = hosted_instance(ctx).map_err(|(_, message)| message.to_string())?;

    // The manifest on disk is new, so the cache indexed by the old one has to
    // go; `activate_hosting` is the same call the GUI and the daemon make and
    // it clears the cache as part of pointing hosting at the data directory.
    activate_hosting(
        &ctx.sync_host,
        &ctx.manifest_cache,
        hosted.instance_id.clone(),
        hosted.data_dir,
        hosted.instance_root,
        hosted.sync_password,
        runtime_hint,
        ctx.sink.clone(),
    )?;

    // Apply deliberately does not restart TES3MP, which reads its plugin list
    // once at start. A server that is positively not running cannot be stale;
    // anything else (running, or an embedder that cannot tell) is.
    let server_running = ctx.process_manager.as_ref().and_then(|manager| {
        manager
            .is_running(&hosted.instance_id, ProcessRole::Server)
            .ok()
    });
    let stale = server_running != Some(false);
    if stale {
        ctx.tes3mp_plugin_list_stale.store(true, Ordering::Relaxed);
    }
    Ok(stale)
}

/// Payload of the event a restart emits, next to the audit line every
/// `/admin` request already writes.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminRestartEvent {
    admin: String,
    pid: Option<u32>,
    started_at: Option<String>,
    /// Whether there was a live server to stop, or the restart started one
    /// that had already gone away.
    was_running: bool,
}

/// `POST /admin/restart` — stop the TES3MP dedicated server and start it again
/// now.
///
/// The lever apply deliberately does not pull: TES3MP reads its plugin list
/// once, at start, so an applied mod list only reaches players' sessions after
/// this. It kicks everyone connected, which is why the admin chooses the
/// moment.
///
/// A server that is down is started at once, also one that has never come up.
///
/// Only the embedder that supervises the game server can restart it, so a `409`
/// — not a `500` — is the answer on the desktop app and on a `--sync-only`
/// daemon, and nothing is attempted in either case. Serialized behind the same
/// write lock as apply, taken without waiting: a restart queued behind a
/// five-minute rebuild is never what the caller meant.
async fn restart(
    State(ctx): State<Arc<ServerContext>>,
    Extension(identity): Extension<AdminIdentity>,
) -> Response {
    if ctx.process_manager.is_none() {
        return error_response(
            StatusCode::CONFLICT,
            "This host does not supervise a TES3MP dedicated server, so there is nothing to \
             restart",
        );
    }
    if !ctx.game_server.is_supervising() {
        return error_response(
            StatusCode::CONFLICT,
            "This host is not running a TES3MP dedicated server (started with --sync-only), so \
             there is nothing to restart",
        );
    }

    let _guard = match write_lock_now(
        &ctx,
        "Another admin change is in progress; try again when it finishes",
    ) {
        Ok(guard) => guard,
        Err((status, message)) => return error_response(status, message),
    };

    let hosted = match hosted_instance(&ctx) {
        Ok(hosted) => hosted,
        Err((status, message)) => return error_response(status, message),
    };

    let outcome = blocking({
        let ctx = Arc::clone(&ctx);
        move || {
            game_server::restart(&ctx).map_err(|error| match error {
                StartError::Refused(reason) => AdminError {
                    status: StatusCode::CONFLICT,
                    message: format!("Not restarted: {reason}"),
                },
                StartError::ShuttingDown => AdminError {
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    message: "Not restarted: the host is being stopped".to_string(),
                },
                StartError::Failed(reason) => reason.into(),
            })
        }
    })
    .await;

    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => return error.into_response(),
    };

    log::info!(
        "{}TES3MP server restarted by admin {} for instance \"{}\"{}",
        ctx.log_label,
        identity.name,
        hosted.instance_id,
        match outcome.pid {
            Some(pid) => format!(" (pid {pid})"),
            None => String::new(),
        }
    );

    emit_event(
        &*ctx.sink,
        ADMIN_RESTART_EVENT,
        &AdminRestartEvent {
            admin: identity.name,
            pid: outcome.pid,
            started_at: outcome.started_at.clone(),
            was_running: outcome.was_running,
        },
    );

    Json(outcome).into_response()
}

fn plan_names(plan: &ApplyPlan) -> Vec<String> {
    plan.installs
        .iter()
        .map(|install| install.name.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(value: &str) -> HeaderMap {
        let mut map = HeaderMap::new();
        map.insert(AUTHORIZATION, HeaderValue::from_str(value).unwrap());
        map
    }

    /// A folder for uploads that goes with the test.
    struct Uploads(PathBuf);

    impl Drop for Uploads {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Uploads {
        fn new() -> Self {
            let name = format!("lerevar-uploads-{}", Uuid::new_v4());
            let folder = Self(std::env::temp_dir().join(name));
            std::fs::create_dir_all(uploads_dir(&folder.0)).unwrap();
            folder
        }

        /// Receives an upload of these pieces that nobody has announced.
        async fn receive(
            &self,
            pieces: &[&'static str],
            limits: UploadLimits,
            largest: u64,
        ) -> Result<u64, StatusCode> {
            let place = Place {
                path: &uploads_dir(&self.0).join("it.part"),
                data_dir: &self.0,
                limits,
                largest,
            };
            let pieces: Vec<_> = pieces
                .iter()
                .map(|piece| Ok::<_, String>(Bytes::from(*piece)))
                .collect();
            let mut pieces = futures_util::stream::iter(pieces);
            let received = receive(&mut pieces, None, place).await;
            assert!(std::fs::metadata(place.path).unwrap().len() <= largest);
            received.map_err(|refused| refused.status)
        }
    }

    /// The body comes in pieces and without a length, which is how a client
    /// would get around a check of the header alone.
    #[tokio::test]
    async fn an_upload_that_grows_past_a_limit_is_refused() {
        let folder = Uploads::new();
        let pieces = ["1234", "5678"];
        let limits = |not_applied, stays_free| UploadLimits {
            not_applied,
            stays_free,
        };
        let too_large = Err(StatusCode::PAYLOAD_TOO_LARGE);
        let no_room = Err(StatusCode::INSUFFICIENT_STORAGE);
        let free = u64::MAX / 2;
        assert_eq!(folder.receive(&pieces, limits(8, 0), 8).await, Ok(8));
        assert_eq!(folder.receive(&pieces, limits(8, 0), 7).await, too_large);
        assert_eq!(folder.receive(&pieces, limits(7, 0), 8).await, too_large);
        assert_eq!(folder.receive(&pieces, limits(8, free), 8).await, no_room);

        // Others that are on their way count, too.
        std::fs::write(uploads_dir(&folder.0).join("other.part"), "1").unwrap();
        assert_eq!(folder.receive(&pieces, limits(8, 0), 8).await, too_large);
        assert_eq!(folder.receive(&pieces, limits(9, 0), 8).await, Ok(8));
    }

    #[tokio::test(start_paused = true)]
    async fn an_upload_that_falls_silent_is_given_up() {
        let folder = Uploads::new();
        let place = Place {
            path: &uploads_dir(&folder.0).join("it.part"),
            data_dir: &folder.0,
            limits: UploadLimits::default(),
            largest: 100,
        };
        let mut silent = futures_util::stream::pending::<Result<Bytes, String>>();
        let received = receive(&mut silent, Some(8), place);
        let received = tokio::time::timeout(LONGEST_SILENCE * 2, received).await;
        let refused = received.expect("it waits for ever").unwrap_err();
        assert_eq!(refused.status, StatusCode::REQUEST_TIMEOUT);
    }

    #[test]
    fn a_bearer_header_yields_its_token() {
        assert_eq!(
            bearer_token(&headers("Bearer abc123")).as_deref(),
            Some("abc123")
        );
        assert_eq!(
            bearer_token(&headers("bearer abc123")).as_deref(),
            Some("abc123")
        );
        assert_eq!(
            bearer_token(&headers("BEARER  abc123 ")).as_deref(),
            Some("abc123")
        );
    }

    #[test]
    fn anything_that_is_not_a_non_empty_bearer_token_yields_none() {
        assert!(bearer_token(&HeaderMap::new()).is_none());
        assert!(bearer_token(&headers("Basic abc123")).is_none());
        assert!(bearer_token(&headers("Bearer")).is_none());
        assert!(bearer_token(&headers("Bearer ")).is_none());
        assert!(bearer_token(&headers("abc123")).is_none());
    }
}
