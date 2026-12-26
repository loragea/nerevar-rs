//! Commands of the co-admin page. What they do is `lerevar_core::admin_client`;
//! here the id of a saved host and the address that the page shows become the client
//! that carries the token there, and a refusal gets the words the page shows.

use std::sync::{Arc, Mutex};

use lerevar_core::admin::{
    AdminNewServer, AdminServerSettings, AdminServerSettingsChange, StagedPackage,
};
use lerevar_core::admin_client::load_order::LoadOrderEdit;
use lerevar_core::admin_client::server::{self, EditedServer, Made, ManagedServer};
use lerevar_core::admin_client::servers::{self, HostServer, HostServers};
use lerevar_core::admin_client::settings;
use lerevar_core::admin_client::undo::{ApplyAnswer, UndoAnswer, UndoHistory};
use lerevar_core::admin_client::{
    AdminAddress, AdminClient, AdminProblem, AdminUploads, ChosenArchive, FoundAddress, SavedHost,
    SavedHosts,
};
use lerevar_core::data::LerevarConfig;
use tauri::{AppHandle, Manager, State};

use crate::reporter::TauriEventSink;
use crate::AppState;

type Answer<T> = Result<T, AdminProblem>;

fn explained<T>(answer: Answer<T>) -> Answer<T> {
    answer.map_err(AdminProblem::explained)
}

fn explained_after(answer: Answer<Made>) -> Answer<Made> {
    explained(answer.map(explained))
}

/// The same for a change that the history does not take back.
fn explained_with(
    history: &UndoHistory,
    client: &AdminClient,
    answer: Answer<Made>,
) -> Answer<Made> {
    explained_after(answer.map(|made| made.map(|server| history.show(client, server))))
}

fn config_of(state: &Mutex<AppState>) -> Answer<LerevarConfig> {
    let state = state
        .lock()
        .map_err(|_| AdminProblem::local("App state lock poisoned"))?;
    Ok(state.lerevar_config.clone())
}

#[tauri::command]
pub fn list_co_admin_hosts(
    hosts: State<'_, SavedHosts>,
    state: State<'_, Mutex<AppState>>,
) -> Answer<Vec<SavedHost>> {
    hosts.list(&config_of(&state)?)
}

/// The full address behind what somebody typed, to be shown before they enter
/// the token that will be sent there.
#[tauri::command]
pub async fn find_co_admin_host(host: String, port: u16) -> Answer<FoundAddress> {
    explained(AdminAddress::find(&host, port).await)
}

/// Saves a host once it has accepted `token`, and returns its id. The token
/// comes in here and goes out to nobody but the host.
#[tauri::command]
pub async fn add_co_admin_host(
    hosts: State<'_, SavedHosts>,
    address: String,
    looked_for: String,
    token: String,
) -> Answer<String> {
    explained(hosts.add(&address, &looked_for, &token).await)
}

#[tauri::command]
pub fn forget_co_admin_host(hosts: State<'_, SavedHosts>, host_id: String) -> Answer<()> {
    hosts.forget(&host_id)
}

#[tauri::command]
pub async fn get_co_admin_server(
    hosts: State<'_, SavedHosts>,
    history: State<'_, UndoHistory>,
    host_id: String,
    address: String,
) -> Answer<ManagedServer> {
    let client = hosts.client(&host_id, &address)?;
    let read = hosts.read_server(&host_id, &address).await;
    explained(read.map(|server| history.show(&client, server)))
}

#[tauri::command]
pub async fn edit_co_admin_load_order(
    hosts: State<'_, SavedHosts>,
    history: State<'_, UndoHistory>,
    host_id: String,
    address: String,
    seen: String,
    edit: LoadOrderEdit,
) -> Answer<EditedServer> {
    let client = hosts.client(&host_id, &address)?;
    explained(history.edit(&client, &seen, &edit).await)
}

#[tauri::command]
pub async fn remove_co_admin_package(
    hosts: State<'_, SavedHosts>,
    history: State<'_, UndoHistory>,
    host_id: String,
    address: String,
    package: String,
    staged_at: Option<String>,
) -> Answer<Made> {
    let client = hosts.client(&host_id, &address)?;
    explained_after(
        history
            .remove(&client, &package, staged_at.as_deref())
            .await,
    )
}

/// Applies nothing yet if that deletes mods which this computer cannot bring back, unless they
/// are among those that the co-admin has `agreed` to lose.
#[tauri::command]
pub async fn apply_co_admin_changes(
    hosts: State<'_, SavedHosts>,
    history: State<'_, UndoHistory>,
    state: State<'_, Mutex<AppState>>,
    host_id: String,
    address: String,
    seen: String,
    agreed: Vec<String>,
) -> Answer<ApplyAnswer> {
    let client = hosts.client(&host_id, &address)?;
    let config = config_of(&state)?;
    let joined = hosts.joined_at(&config, &host_id, &address)?;
    let answer = history
        .apply(&client, &seen, joined.as_ref(), &agreed)
        .await;
    explained(answer.map(|answer| ApplyAnswer {
        made: answer.made.map(explained),
        ..answer
    }))
}

#[tauri::command]
pub async fn discard_co_admin_changes(
    hosts: State<'_, SavedHosts>,
    history: State<'_, UndoHistory>,
    host_id: String,
    address: String,
    seen: String,
) -> Answer<Made> {
    let client = hosts.client(&host_id, &address)?;
    explained_after(history.discard(&client, &seen).await)
}

/// Takes back the change that the page shows as the last one. Files that have to be sent for
/// it are an upload like any other, with `upload_id`.
#[tauri::command]
pub async fn undo_co_admin_change(
    app: AppHandle,
    history: State<'_, UndoHistory>,
    uploads: State<'_, AdminUploads>,
    host_id: String,
    address: String,
    step: String,
    upload_id: String,
) -> Answer<UndoAnswer> {
    let client = app.state::<SavedHosts>().client(&host_id, &address)?;
    let sink = Arc::new(TauriEventSink::new(app));
    let answer = history
        .undo(&client, &step, &uploads, sink, &upload_id)
        .await;
    explained(answer.map(|answer| UndoAnswer {
        made: explained(answer.made),
        ..answer
    }))
}

#[tauri::command]
pub async fn restart_co_admin_game_server(
    hosts: State<'_, SavedHosts>,
    history: State<'_, UndoHistory>,
    host_id: String,
    address: String,
) -> Answer<Made> {
    let client = hosts.client(&host_id, &address)?;
    explained_with(&history, &client, server::restart_server(&client).await)
}

/// An empty `page` removes the link.
#[tauri::command]
pub async fn set_co_admin_download_page(
    hosts: State<'_, SavedHosts>,
    history: State<'_, UndoHistory>,
    host_id: String,
    address: String,
    page: String,
) -> Answer<Made> {
    let client = hosts.client(&host_id, &address)?;
    let set = server::set_download_page(&client, &page).await;
    explained_with(&history, &client, set)
}

#[tauri::command]
pub async fn get_co_admin_settings(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
) -> Answer<Option<AdminServerSettings>> {
    explained(settings::read_settings(&hosts.client(&host_id, &address)?).await)
}

/// The change may have a password in it, which goes to the host and nowhere else.
#[tauri::command]
pub async fn change_co_admin_settings(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
    change: AdminServerSettingsChange,
) -> Answer<AdminServerSettings> {
    explained(settings::change_settings(&hosts.client(&host_id, &address)?, &change).await)
}

#[tauri::command]
pub async fn list_co_admin_servers(
    hosts: State<'_, SavedHosts>,
    host_id: String,
) -> Answer<HostServers> {
    explained(hosts.read_servers(&host_id).await)
}

/// Makes a server on the host whose own address is `address`. Answered when the server
/// is up. Its password goes to the host and nowhere else.
#[tauri::command]
pub async fn make_co_admin_server(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
    new: AdminNewServer,
) -> Answer<HostServer> {
    explained(servers::make_server(&hosts.host_client(&host_id, &address)?, &new).await)
}

#[tauri::command]
pub async fn remove_co_admin_server(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
) -> Answer<HostServer> {
    let (host, name) = hosts.server_on_host(&host_id, &address)?;
    explained(servers::remove_server(&host, &name).await)
}

#[tauri::command]
pub async fn restore_co_admin_server(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
) -> Answer<HostServer> {
    let (host, name) = hosts.server_on_host(&host_id, &address)?;
    explained(servers::restore_server(&host, &name).await)
}

/// Returns what is left of the server, if anything.
#[tauri::command]
pub async fn purge_co_admin_server(
    hosts: State<'_, SavedHosts>,
    host_id: String,
    address: String,
) -> Answer<Option<String>> {
    let (host, name) = hosts.server_on_host(&host_id, &address)?;
    explained(servers::purge_server(&host, &name).await)
}

/// Lets the co-admin choose mod archives. An empty list means they chose none.
#[tauri::command]
pub async fn pick_co_admin_archives(
    uploads: State<'_, AdminUploads>,
) -> Answer<Vec<ChosenArchive>> {
    let chosen = rfd::AsyncFileDialog::new()
        .set_title("Select mod archives to upload")
        .add_filter("Mod archives", &["zip", "7z", "rar", "tar.gz", "tgz"])
        .add_filter("All files", &["*"])
        .pick_files()
        .await;
    Ok(chosen
        .unwrap_or_default()
        .iter()
        .map(|file| uploads.choose(file.path()))
        .collect())
}

#[tauri::command]
pub async fn upload_co_admin_archive(
    app: AppHandle,
    uploads: State<'_, AdminUploads>,
    host_id: String,
    address: String,
    upload_id: String,
    path: String,
    package_name: String,
) -> Answer<StagedPackage> {
    let client = app.state::<SavedHosts>().client(&host_id, &address)?;
    let sink = Arc::new(TauriEventSink::new(app.clone()));
    let sent = uploads
        .upload(&client, sink, &upload_id, &path, &package_name)
        .await;
    explained(sent.inspect(|upload| app.state::<UndoHistory>().uploaded(&client, upload)))
}

#[tauri::command]
pub fn cancel_co_admin_upload(uploads: State<'_, AdminUploads>, upload_id: String) {
    uploads.cancel(&upload_id);
}
