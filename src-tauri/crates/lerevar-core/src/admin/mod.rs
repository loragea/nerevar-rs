//! Co-admin identity for the headless host.
//!
//! A player authenticates with the shared sync password (`sync_auth`); a
//! co-admin authenticates as *somebody*, with a named bearer token stored in
//! `<data dir>/.lerevar/admins.json` ([`store`]). What a co-admin may do is
//! decided by their role's capability set ([`capability`]), never by an
//! is-admin flag, so later roles are table entries rather than new branches.
//!
//! The HTTP side — bearer extraction, the capability guard, the audit line —
//! lives in `lerevar_server::routes::admin`; this module is the model.

/// Event name for the one audit line every authenticated `/admin` request
/// emits through the `EventSink` (admin name, role, method, path, response
/// status). The daemon's sink logs it at `info` so it lands in journald with
/// the other host lifecycle events.
pub const ADMIN_REQUEST_EVENT: &str = "admin-request";

/// Event name for the line `POST /admin/restart` emits once the TES3MP
/// dedicated server is back up: who asked, and the pid it came back as. The
/// audit line every `/admin` request emits ([`ADMIN_REQUEST_EVENT`]) already
/// records that the call happened and what it answered; this one records the
/// part only the handler knows.
pub const ADMIN_RESTART_EVENT: &str = "admin-restart";

/// Event name for the summary `POST /admin/apply` emits once the new manifest
/// is live: what was installed and removed, and whether a running TES3MP
/// server is now behind that manifest. The daemon's sink logs it at `info`
/// next to the audit line, because the stale-plugin-list warning is the one
/// thing an operator has to act on after an apply.
pub const ADMIN_APPLY_EVENT: &str = "admin-apply";

/// Event name for the line a change of the download page emits: who, and
/// where players are pointed from now on.
pub const ADMIN_DOWNLOAD_PAGE_EVENT: &str = "admin-download-page";

/// Event name for the line a change of a server's scripts emits: who, and which scripts at
/// which commits it has from the next start of its game on.
pub const ADMIN_SCRIPTS_EVENT: &str = "admin-scripts";

pub mod apply;
pub mod capability;
pub mod scripts;
pub mod servers;
pub mod staging;
pub mod status;
pub mod store;
pub mod upload;

pub use apply::{
    execute_apply, instance_name_for_rebuild, plan_apply, ApplyOutcome, ApplyPlan, PlannedInstall,
};
#[cfg(any(test, feature = "test-util"))]
pub use capability::ROLE_TEST_STATUS_ONLY;
pub use capability::{
    capabilities_for_role, known_role_names, role_grants, role_is_known, Capability, ROLE_ADMIN,
};
pub use scripts::{
    AdminFoundScript, AdminFoundScripts, AdminLeftOutFile, AdminOfferedScript, AdminScriptChanges,
    AdminScriptChoice, AdminScriptProblem, AdminScriptQuestion, AdminScriptSet, AdminScriptSetting,
    AdminScriptSettings, AdminScriptSettingsKind, AdminScriptSource, AdminScriptSourceFetch,
    AdminScriptSourceState, AdminScriptSources, AdminScriptVersion, AdminScriptsBack,
    AdminScriptsChange, AdminServerScript, AdminServerScripts,
};
pub use servers::{
    AdminNewServer, AdminServer, AdminServerDeleted, AdminServerSettings,
    AdminServerSettingsChange, AdminServerState, AdminServers,
};
pub use staging::{
    available_package_names, clear_staging, data_package_names, load_pending, pending_path,
    save_pending, says_the_same, staged_archive_path, staged_package_dir, staging_dir,
    staging_revision, validate_pending_load_order, validate_staged_package_name, PendingChanges,
    StagedPackage, MAX_PACKAGE_NAME_LEN, PENDING_FILE, PENDING_SET_VERSION, STAGING_DIR,
};
pub use status::{
    build_admin_status, current_revision, read_load_order, read_pending, AdminGameServerDown,
    AdminLoadOrder, AdminLoadOrderSummary, AdminManifestSummary, AdminPendingChanges,
    AdminPendingReply, AdminStatus, APPLY_ID_HEADER, EXPECTED_APPLY_HEADER,
    EXPECTED_REVISION_HEADER,
};
pub use store::{
    add_admin, admins_file_path, generate_token, list_admins, load_admins, revoke_admin,
    save_admins, token_hash, AdminRecord, AdminStore, NewAdmin, ADMINS_FILE, ADMIN_STORE_VERSION,
    ADMIN_TOKEN_BYTES,
};
pub(crate) use store::{read_admins, write_private};
pub use upload::{stage_uploaded_archive, NotStaged, UploadLimits};
