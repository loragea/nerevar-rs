// Learn more about Tauri commands at https://tauri.app/develop/calling-rust/
mod app_update;
mod closing;
mod co_admin;
mod co_admin_scripts;
mod config;
mod connection;
mod file_actions;
mod instance_data;
mod instance_settings;
mod mo2_plugin;
mod only_start;
mod port_conflict;
mod reporter;
mod session_end;
mod sync_client;
mod sync_host;

// lerevar-core module shims (leaf-layer split, step 5): these modules now
// live in lerevar-core; re-exporting them here as `crate::x` keeps every
// existing `crate::data::...`, `crate::instance_setup::...`, etc. path in
// untouched files resolving unchanged.
pub(crate) use lerevar_core::data;
pub(crate) use lerevar_core::github_getters;
pub(crate) use lerevar_core::instance_setup;
// `sync_auth`'s only remaining app-side consumer was `sync_roundtrip_test.rs`
// (`#[cfg(test)]`): its production call sites (`lerevar_server`, `sync_client`) moved into
// core in the mid-layer split (step 6), and the test itself relocated into
// `lerevar-core/tests/sync_roundtrip.rs` (step 8), so this shim has no consumers left and
// is dropped. `sync_paths` has no remaining app-side consumer at all (same reason) and its
// step-5 shim is dropped outright.
// `openmw_ini_importer`'s only remaining app-side consumers
// (`validate_global_openmw_config`/`generate_default_global_openmw_config`) moved into
// core's `config::lerevar_config` in the top-layer split (step 7), so this shim is now
// unused and dropped outright too — same reasoning as `sync_paths`.

// lerevar-core module shims (mid-layer split, step 6): `process_manager` and
// `lerevar_server` moved wholesale (no app-side command residue — process launching has
// no #[tauri::command] fns of its own, and the embedded server has no Tauri surface at
// all), so they're pure re-exports here like the step-5 leaf modules above.
// `instance_data`/`instance_settings`/`sync_host`/`sync_client`/`port_conflict` are NOT
// shimmed this way: each kept a real app-side file (its `commands.rs`, or `sync.rs` /
// `port_conflict.rs`) that itself re-exports the rest of its core-side module.
pub(crate) use lerevar_core::lerevar_server;
pub(crate) use lerevar_core::process_manager;

// lerevar-core module shims (top-layer split, step 7): `app_state` and
// `supervisor` moved wholesale (no app-side command residue — `AppState` is
// a plain data type with no `#[tauri::command]` fns of its own, and the
// supervisor's async fns are called directly from `run()` below, not
// exposed as commands), so they're pure re-exports like the mid-layer
// modules above. `config`/`connection`/`port_conflict`/`instance_data`/
// `instance_settings`/`sync_host`/`sync_client` are NOT shimmed this way:
// each keeps a real app-side file (its `mod.rs`, `commands.rs`, or
// `instance_delete.rs`/`instance_edit.rs`) that itself re-exports the rest
// of its core-side module.
pub(crate) use lerevar_core::supervisor;
pub(crate) use lerevar_core::AppState;

use crate::data::GithubReleaseResponse;
use crate::data::LerevarConfig;
use crate::data::NewInstanceConfig;
use crate::instance_data::commands::ModListTurn;
use crate::process_manager::ProcessManager;
use crate::reporter::{EventSink, TauriEventSink};
use crate::sync_client::SyncCoordinator;
use crate::sync_host::{new_shared_hosting_manifest_cache, new_shared_sync_host};
use lerevar_core::admin_client::undo::{self, UndoHistory};
use lerevar_core::admin_client::{AdminUploads, SavedHosts};
use lerevar_core::config::UnreadableConfig;
use lerevar_core::morrowind_locate::MorrowindCandidate;
use lerevar_core::runtime::{
    resolve_runtime_hint, select_release_asset, RuntimeHint, RuntimeHintResolution,
    RuntimeInspection, RuntimeSource, TargetPlatform, TrustedRepo, TrustedRuntimeRepos,
};
use std::sync::{Arc, Mutex};
use tauri::State;
use tauri::{Manager, RunEvent};
use tauri_plugin_log::RotationStrategy;
use tokio::sync::watch;

#[tauri::command]
/// Lists a TES3MP repository's GitHub releases for the runtime picker.
///
/// `repo` is what the picker's repository field holds; omitting it (an older
/// caller, or the field left at its default) lists the official repository.
async fn get_all_releases(repo: Option<String>) -> Result<Vec<GithubReleaseResponse>, String> {
    github_getters::get_all_releases(repo.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_app_version() -> String {
    app_update::current_app_version()
}

#[tauri::command]
async fn check_for_app_update() -> Result<app_update::AppUpdateStatus, String> {
    app_update::check_for_update().await
}

#[tauri::command]
async fn download_and_run_lerevar_update(
    app: tauri::AppHandle,
    process_manager: State<'_, Arc<ProcessManager>>,
    release_id: u64,
    may_stop_server: bool,
) -> Result<(), String> {
    let installer = app_update::download_installer(release_id).await?;
    closing::before_an_update(process_manager.inner(), may_stop_server).await?;
    app_update::run_installer(&installer)?;
    app.exit(0);
    Ok(())
}

#[tauri::command]
fn load_or_create_lerevar_config(
    state: State<'_, Mutex<AppState>>,
) -> Result<LerevarConfig, String> {
    config::load_or_create_lerevar_config(state.inner())
}

/// Set while the app runs without the config it had; see [`UnreadableConfig`].
#[tauri::command]
fn get_unreadable_config(
    state: State<'_, Mutex<AppState>>,
) -> Result<Option<UnreadableConfig>, String> {
    let guard = state
        .lock()
        .map_err(|_| "App state lock poisoned".to_string())?;
    Ok(guard.unreadable_config.clone())
}

/// Ends the app before it has a window, with the reason in a dialog. Without a config it
/// can neither read nor save anything.
fn cannot_start(config_path: &std::path::Path, reason: &str) -> ! {
    log::error!("Cannot start without {}: {reason}", config_path.display());
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Lerevar cannot start")
        .set_description(format!(
            "Lerevar cannot open its settings file:\n{}\n\n{reason}\n\nNothing in it was \
             changed. Check that you may write in its folder and that the disk has room, then \
             start Lerevar again.",
            config_path.display()
        ))
        .show();
    std::process::exit(1)
}

#[tauri::command]
async fn complete_onboarding(state: State<'_, Mutex<AppState>>) -> Result<(), String> {
    config::complete_onboarding(state.inner())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn open_directory_picker() -> Result<String, String> {
    file_actions::open_directory_picker().map_err(|e| e.to_string())
}

#[tauri::command]
fn open_csv_file_picker() -> Result<String, String> {
    file_actions::open_csv_file_picker().map_err(|e| e.to_string())
}

#[tauri::command]
fn open_esm_file_picker() -> Result<String, String> {
    file_actions::open_esm_file_picker().map_err(|e| e.to_string())
}

#[tauri::command]
fn pick_runtime_directory() -> Result<String, String> {
    file_actions::open_runtime_directory_picker().map_err(|e| e.to_string())
}

#[tauri::command]
fn pick_runtime_archive() -> Result<String, String> {
    file_actions::open_runtime_archive_picker().map_err(|e| e.to_string())
}

/// What a runtime source would install, checked before installing it — so a
/// local pick is validated in the create form instead of failing the create.
/// A `githubRelease` errors: nothing of it is on disk to look at yet.
#[tauri::command]
fn inspect_runtime_source(source: RuntimeSource) -> Result<RuntimeInspection, String> {
    lerevar_core::runtime::inspect_source(&source)
}

/// The GitHub repositories this player trusts for TES3MP runtimes.
#[tauri::command]
fn get_trusted_runtime_repos(
    state: State<'_, Mutex<AppState>>,
) -> Result<Vec<TrustedRepo>, String> {
    config::list_trusted_runtime_repos(state.inner())
}

/// Adds a repository to the trusted runtime sources. Only the settings screen
/// calls this: a host can suggest a repository but never add one.
#[tauri::command]
fn add_trusted_runtime_repo(
    state: State<'_, Mutex<AppState>>,
    repo: String,
) -> Result<Vec<TrustedRepo>, String> {
    config::trust_runtime_repo(state.inner(), repo)
}

#[tauri::command]
fn remove_trusted_runtime_repo(
    state: State<'_, Mutex<AppState>>,
    repo: String,
) -> Result<Vec<TrustedRepo>, String> {
    config::untrust_runtime_repo(state.inner(), repo)
}

/// What a host's advertised runtime may do to the runtime picker: preselect
/// its repository and tag when the player trusts that repository, or say why
/// it will not be used when they do not.
#[tauri::command]
fn resolve_host_runtime_hint(
    state: State<'_, Mutex<AppState>>,
    hint: Option<RuntimeHint>,
) -> Result<RuntimeHintResolution, String> {
    let guard = state
        .lock()
        .map_err(|_| "App state lock poisoned".to_string())?;
    Ok(resolve_runtime_hint(
        hint.as_ref(),
        &TrustedRuntimeRepos::from_config(&guard.lerevar_config),
        TargetPlatform::current(),
    ))
}

/// The asset of `release` this machine would download: the one `asset_name`
/// names, or the one the platform naming rules pick when it is empty.
///
/// The frontend asks so it can *show* the download — its file name and its
/// size — before the player agrees to it. The answer comes from the same
/// `select_release_asset` the installer uses, so the screen cannot promise a
/// file the install would not fetch.
#[tauri::command]
fn select_runtime_asset(
    release: GithubReleaseResponse,
    asset_name: Option<String>,
) -> Result<crate::data::GithubAssetResponse, String> {
    select_release_asset(
        &release,
        TargetPlatform::current(),
        asset_name.as_deref().unwrap_or_default(),
    )
    .cloned()
}

#[tauri::command]
fn open_directory(path: String) -> Result<(), String> {
    file_actions::open_directory(path.to_string()).map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_root_path(state: State<'_, Mutex<AppState>>, path: String) -> Result<(), String> {
    config::set_root_path(state.inner(), path)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_sync_port(state: State<'_, Mutex<AppState>>, port: i32) -> Result<(), String> {
    config::set_sync_port(state.inner(), port)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn set_allow_servers_without_password(
    state: State<'_, Mutex<AppState>>,
    allow: bool,
) -> Result<(), String> {
    config::set_allow_servers_without_password(state.inner(), allow)
}

#[tauri::command]
async fn add_instance(
    state: State<'_, Mutex<AppState>>,
    new_instance: NewInstanceConfig,
    operation_id: Option<String>,
) -> Result<(), String> {
    config::add_instance(state.inner(), new_instance, operation_id).await
}

#[tauri::command]
async fn validate_global_openmw_config() -> Result<bool, String> {
    config::validate_global_openmw_config()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn generate_default_global_openmw_config(
    morrowind_installation_path: String,
) -> Result<(), String> {
    config::generate_default_global_openmw_config(morrowind_installation_path)
        .await
        .map_err(|e| e.to_string())
}

/// The Morrowind installations onboarding can offer instead of a file picker.
/// An empty list means "nothing found here" — the screen falls back to the
/// picker, which is what every install did before this.
#[tauri::command]
fn find_morrowind_installations() -> Vec<MorrowindCandidate> {
    lerevar_core::morrowind_locate::find_morrowind_data_files()
}

/// Where the joining path puts instances unless the player opens "advanced"
/// and picks somewhere else. Created here, so the path the screen shows is a
/// directory that exists.
#[tauri::command]
fn default_player_data_directory() -> Result<String, String> {
    lerevar_core::config::ensure_default_instances_dir()
}

/// Writes the OpenMW scaffold from a Morrowind `Data Files` directory and
/// records the directory in `config.json`. Both onboarding paths use it.
#[tauri::command]
async fn set_morrowind_data_files(
    state: State<'_, Mutex<AppState>>,
    morrowind_data_files: String,
) -> Result<(), String> {
    lerevar_core::config::set_morrowind_data_files(state.inner(), morrowind_data_files).await
}

/// A free instance name near `desired_name` — the join flow names an instance
/// after the host's own instance, which two hosts may well share.
#[tauri::command]
fn unique_synced_instance_name(
    state: State<'_, Mutex<AppState>>,
    desired_name: String,
) -> Result<String, String> {
    let guard = state
        .lock()
        .map_err(|_| "App state lock poisoned".to_string())?;
    Ok(lerevar_core::config::unique_synced_instance_name(
        &guard.lerevar_config,
        &desired_name,
    ))
}

/// How large `Lerevar.log` grows before a new one is started. The one before it is
/// kept beside it, so a fault from earlier in the evening is still there to be
/// reported, and the two take up at most twice this.
const LONGEST_LOG: u128 = 5 * 1024 * 1024;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // The first of all, so that a second start touches nothing before it ends.
        .plugin(only_start::plugin())
        .plugin(
            tauri_plugin_log::Builder::new()
                .level(log::LevelFilter::Info)
                .max_file_size(LONGEST_LOG)
                .rotation_strategy(RotationStrategy::KeepSome(1))
                .build(),
        )
        .setup(|app| {
            app.manage(Mutex::new(AppState::default()));

            let config_path = config::lerevar_config_file_path();
            let (config, unreadable_config) = config::open_lerevar_config_at(&config_path)
                .unwrap_or_else(|reason| cannot_start(&config_path, &reason));
            {
                let state = app.state::<Mutex<AppState>>();
                let mut state = state.lock().unwrap();
                state.lerevar_config_path = config_path.to_string_lossy().to_string();
                state.lerevar_config = config;
                state.unreadable_config = unreadable_config;
            }

            // Build the sink once and reuse it everywhere below (AppState,
            // the startup port probe, and the server supervisor) instead of
            // constructing a fresh TauriEventSink per use.
            let event_sink: Arc<dyn EventSink> =
                Arc::new(TauriEventSink::new(app.handle().clone()));
            app.state::<Mutex<AppState>>().lock().unwrap().event_sink = Some(event_sink.clone());

            // DISABLED CONFIG WATCHER FOR NOW AS EVEN INTERNAL CHANGES TRIGGER IT AND WILL
            // CAUSE UNECESSARY RE-RENDERS IN REACT

            // config::spawn_config_file_watcher(app.handle().clone());

            // Start web server supervisor: it will restart when sync_port changes.
            let initial_port = app
                .state::<Mutex<AppState>>()
                .lock()
                .unwrap()
                .lerevar_config
                .sync_port;

            let needs_sync_server = app
                .state::<Mutex<AppState>>()
                .lock()
                .unwrap()
                .lerevar_config
                .needs_sync_server();

            let (tx, rx) = watch::channel(initial_port);
            let (retry_tx, retry_rx) = watch::channel(0u64);
            let (enabled_tx, enabled_rx) = watch::channel(needs_sync_server);
            app.state::<Mutex<AppState>>()
                .lock()
                .unwrap()
                .server_port_tx = Some(tx);
            app.state::<Mutex<AppState>>()
                .lock()
                .unwrap()
                .server_retry_tx = Some(retry_tx);
            app.state::<Mutex<AppState>>()
                .lock()
                .unwrap()
                .server_enabled_tx = Some(enabled_tx);

            let sync_host = new_shared_sync_host();
            let manifest_cache = new_shared_hosting_manifest_cache();
            app.manage(sync_host.clone());
            app.manage(manifest_cache.clone());
            app.manage(Arc::new(SyncCoordinator::new()));
            app.manage(ModListTurn::default());
            app.manage(Arc::new(ProcessManager::new()));
            session_end::end_the_server_first(app);
            app.manage(SavedHosts::beside(&config::lerevar_config_file_path()));
            // Not where the system keeps such files: on many a Linux that is in memory.
            app.manage(AdminUploads::new(
                lerevar_core::config::lerevar_user_data_dir()
                    .unwrap_or_else(|_| std::env::temp_dir()),
            ));
            if let Err(err) = lerevar_core::openmw_ini_importer::restore_interrupted_openmw_launch()
            {
                log::error!("Could not put back the OpenMW config of the last session: {err}");
            }

            let server_ctx = lerevar_server::state::ServerContext::new(sync_host, manifest_cache);
            let startup_config = app
                .state::<Mutex<AppState>>()
                .lock()
                .unwrap()
                .lerevar_config
                .clone();

            // Normally nothing is left, since the end of the app does the same.
            undo::delete_all(&startup_config);
            app.manage(UndoHistory::default());

            if startup_config.onboarding_complete {
                let sink = event_sink.clone();
                tauri::async_runtime::spawn(supervisor::probe_startup_port_conflicts(
                    startup_config,
                    sink,
                ));
            }

            let sink = event_sink.clone();

            // The desktop app always serves plain HTTP; native TLS is the
            // headless daemon's, and its transport lives in that crate.
            tauri::async_runtime::spawn(supervisor::run_server_supervisor(
                rx,
                retry_rx,
                enabled_rx,
                lerevar_server::router(server_ctx),
                sink,
                std::sync::Arc::new(lerevar_core::lerevar_server::PlainHttp),
            ));
            Ok(())
        })
        .plugin(tauri_plugin_opener::init())
        // REGISTER COMMANDS HERE
        .invoke_handler(tauri::generate_handler![
            get_all_releases,
            select_runtime_asset,
            get_app_version,
            check_for_app_update,
            download_and_run_lerevar_update,
            closing::close_and_stop_server,
            load_or_create_lerevar_config,
            get_unreadable_config,
            complete_onboarding,
            open_directory_picker,
            open_csv_file_picker,
            open_esm_file_picker,
            pick_runtime_directory,
            pick_runtime_archive,
            inspect_runtime_source,
            get_trusted_runtime_repos,
            add_trusted_runtime_repo,
            remove_trusted_runtime_repo,
            resolve_host_runtime_hint,
            open_directory,
            set_root_path,
            set_sync_port,
            set_allow_servers_without_password,
            add_instance,
            validate_global_openmw_config,
            generate_default_global_openmw_config,
            find_morrowind_installations,
            default_player_data_directory,
            set_morrowind_data_files,
            unique_synced_instance_name,
            instance_data::commands::scan_instance_data,
            instance_data::commands::get_instance_mods,
            instance_data::commands::edit_instance_mods,
            instance_data::commands::delete_instance_package,
            instance_data::commands::import_mo2_modlist_csv,
            instance_data::commands::resolve_instance_openmw,
            instance_data::commands::write_instance_launch_cfg,
            instance_data::commands::build_instance_manifest,
            instance_data::commands::validate_instance_manifest,
            instance_data::commands::set_hosting_instance,
            sync_host::commands::activate_hosting_instance,
            sync_host::commands::clear_hosting_instance,
            sync_host::commands::get_sync_host_status,
            connection::commands::preview_connection_instance_path,
            connection::commands::resolve_remote_lerevar_address,
            connection::commands::check_game_files,
            connection::commands::add_synced_connection,
            connection::commands::runtime_mismatch_before_first_sync,
            connection::commands::sync_instance_from_remote,
            sync_client::sync::get_instance_sync_status,
            connection::commands::cancel_instance_sync,
            connection::commands::launch_instance_client,
            connection::commands::launch_instance_server,
            connection::commands::stop_instance_process,
            connection::commands::is_instance_process_running,
            connection::commands::get_global_process_status,
            connection::instance_edit::get_instance_connection_settings,
            connection::instance_edit::update_instance,
            connection::instance_edit::set_instance_runtime_hint,
            connection::instance_edit::get_instance_download_page,
            connection::instance_edit::set_instance_download_page,
            connection::commands::update_instance_runtime,
            connection::commands::choose_instance_runtime,
            connection::commands::check_instance_runtime,
            connection::instance_delete::delete_instance,
            port_conflict::check_port_conflicts,
            port_conflict::kill_port_process,
            port_conflict::retry_sync_server,
            mo2_plugin::install_mo2_export_plugin,
            instance_settings::commands::get_instance_setting_definitions,
            instance_settings::commands::get_instance_settings,
            instance_settings::commands::save_instance_settings_command,
            co_admin::list_co_admin_hosts,
            co_admin::find_co_admin_host,
            co_admin::add_co_admin_host,
            co_admin::forget_co_admin_host,
            co_admin::get_co_admin_server,
            co_admin::edit_co_admin_load_order,
            co_admin::remove_co_admin_package,
            co_admin::apply_co_admin_changes,
            co_admin::discard_co_admin_changes,
            co_admin::undo_co_admin_change,
            co_admin::restart_co_admin_game_server,
            co_admin::set_co_admin_download_page,
            co_admin::get_co_admin_settings,
            co_admin::change_co_admin_settings,
            co_admin::list_co_admin_servers,
            co_admin::make_co_admin_server,
            co_admin::remove_co_admin_server,
            co_admin::restore_co_admin_server,
            co_admin::purge_co_admin_server,
            co_admin::pick_co_admin_archives,
            co_admin::upload_co_admin_archive,
            co_admin::cancel_co_admin_upload,
            co_admin_scripts::get_co_admin_scripts,
            co_admin_scripts::change_co_admin_scripts,
            co_admin_scripts::take_back_co_admin_scripts,
            co_admin_scripts::dismiss_co_admin_script_problem,
            co_admin_scripts::get_co_admin_script_settings,
            co_admin_scripts::get_co_admin_script_sources,
            co_admin_scripts::list_co_admin_script_versions,
            co_admin_scripts::get_co_admin_script_changes,
            co_admin_scripts::find_co_admin_scripts,
            co_admin_scripts::fetch_co_admin_script_sources,
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|app_handle, event| {
            let Some(manager) = app_handle.try_state::<Arc<ProcessManager>>() else {
                return;
            };
            match event {
                RunEvent::WindowEvent { event, .. } => {
                    closing::on_window_event(app_handle, &manager, &event)
                }
                RunEvent::ExitRequested { .. } => manager.restore_openmw_session_if_any(),
                RunEvent::Exit => {
                    manager.restore_openmw_session_if_any();
                    // Nothing else can stop it once the app is gone, and it keeps its port.
                    // The window is closed by now, so nobody waits for this.
                    if let Err(error) = manager.stop_server_blocking() {
                        log::warn!("The game server may still run: {error}");
                    }
                    let config = app_handle.state::<Mutex<AppState>>();
                    let config = config.lock().map(|state| state.lerevar_config.clone());
                    if let Ok(config) = config {
                        undo::delete_all(&config);
                    }
                }
                _ => {}
            }
        });
}
