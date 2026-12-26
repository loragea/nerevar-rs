//! A co-admin takes their changes back in the app, against a real host.

mod co_admin_host;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use co_admin_host::{write, zip, CoAdminHost};
use lerevar_core::admin::{
    clear_staging, execute_apply, load_pending, read_load_order, save_pending, staged_package_dir,
    APPLY_ID_HEADER, EXPECTED_APPLY_HEADER,
};
use lerevar_core::admin_client::load_order::LoadOrderEdit;
use lerevar_core::admin_client::server::{read_server, Made, ManagedServer};
use lerevar_core::admin_client::undo::{ApplyAnswer, UndoHistory, UndoableChange};
use lerevar_core::admin_client::{AdminClient, AdminProblem, AdminProblemKind, AdminUploads};
use lerevar_core::data::{InstanceConfig, LerevarConfig};
use lerevar_core::instance_data::{build_manifest, load_load_order, save_load_order, LoadOrder};
use lerevar_core::reporter::{CollectingEventSink, EventSink, NullEventSink};
use lerevar_core::runtime::TrustedRuntimeRepos;
use lerevar_core::sync_client::{sync_if_needed, SyncCoordinator};

const THREE: &[(&str, &[&str])] = &[
    ("ModA", &["a.esp"]),
    ("ModB", &["b.esp"]),
    ("ModC", &["c.esp"]),
];

/// The app of a co-admin who also plays on the server.
struct App<'a> {
    host: &'a CoAdminHost,
    client: AdminClient,
    history: UndoHistory,
    uploads: AdminUploads,
    joined: InstanceConfig,
}

impl<'a> App<'a> {
    fn at(host: &'a CoAdminHost, address: &str) -> Self {
        let root = host.root.join("joined");
        write(
            &root.join("tes3mp/tes3mp-client-default.cfg"),
            b"[General]\ndestinationAddress = localhost\nport = 25565\npassword = \n",
        );
        std::fs::create_dir_all(root.join("data")).unwrap();
        let joined = serde_json::json!({
            "id": "joined", "name": "Friday", "description": "",
            "path": root, "dataDir": root.join("data"),
            "remoteHost": host.address, "remoteSyncPort": 0, "syncPassword": "swordfish",
        });
        Self {
            host,
            client: AdminClient::new(address, 0, host.token.clone()).unwrap(),
            history: UndoHistory::default(),
            uploads: AdminUploads::new(host.root.join("repacked")),
            joined: serde_json::from_value(joined).unwrap(),
        }
    }

    fn of(host: &'a CoAdminHost) -> Self {
        Self::at(host, &host.address)
    }

    async fn sync(&self) {
        let trusted = TrustedRuntimeRepos::builtin_only();
        let outcome = sync_if_needed(
            Arc::new(CollectingEventSink::default()),
            Arc::new(SyncCoordinator::new()),
            &self.joined,
            false,
            &trusted,
            None,
            &[],
        );
        assert!(outcome.await.unwrap().validation.valid);
    }

    async fn look(&self) -> ManagedServer {
        let server = read_server(&self.client).await.unwrap();
        self.history.show(&self.client, server)
    }

    async fn edit(&self, edit: LoadOrderEdit) {
        let seen = self.look().await.seen;
        let edited = self.history.edit(&self.client, &seen, &edit).await;
        edited.unwrap();
    }

    async fn turn_off(&self, package: &str) {
        self.edit(turn(package, false)).await;
    }

    async fn remove(&self, package: &str) {
        let removed = self.history.remove(&self.client, package, None).await;
        removed.unwrap().unwrap();
    }

    async fn upload(&self, package: &str, files: &[&str]) {
        let path = self.host.root.join(format!("{package}.zip"));
        write(&path, &zip(files));
        let chosen = self.uploads.choose(&path).path;
        let (sink, id) = (Arc::new(NullEventSink), "upload");
        let sent = self
            .uploads
            .upload(&self.client, sink, id, &chosen, package);
        self.history.uploaded(&self.client, &sent.await.unwrap());
    }

    async fn try_apply(&self, agreed: &[&str]) -> Result<ApplyAnswer, AdminProblem> {
        let agreed: Vec<String> = agreed.iter().map(|name| name.to_string()).collect();
        let seen = self.look().await.seen;
        self.history
            .apply(&self.client, &seen, Some(&self.joined), &agreed)
            .await
    }

    /// Applies what waits, and expects that all of it can be taken back.
    async fn apply(&self) -> ManagedServer {
        let answer = self.try_apply(&[]).await.unwrap();
        assert_eq!(answer.gone, Vec::<String>::new());
        answer.made.unwrap().unwrap()
    }

    async fn undo_step(&self, id: &str) -> Result<Made, AdminProblem> {
        let sink = Arc::new(NullEventSink);
        self.history
            .undo(&self.client, id, &self.uploads, sink, "undo")
            .await
    }

    async fn try_undo(&self) -> Result<Made, AdminProblem> {
        let step = self.look().await.undo.expect("something to take back");
        self.undo_step(&step.id).await
    }

    async fn undo(&self) -> ManagedServer {
        self.try_undo().await.unwrap().unwrap()
    }

    /// Where the old files are put aside.
    fn put_aside(&self) -> PathBuf {
        self.host.root.join("joined/data/.lerevar/undo")
    }
}

fn turn(package: &str, enabled: bool) -> LoadOrderEdit {
    let package = package.to_string();
    LoadOrderEdit::SetPackageEnabled { package, enabled }
}

fn move_first(package: &str) -> LoadOrderEdit {
    LoadOrderEdit::MovePackage {
        package: package.to_string(),
        after: None,
    }
}

/// The files below `folder` with what is in them, without Lerevar's own.
fn files(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    fn collect(root: &Path, folder: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            if entry.file_name() == ".lerevar" {
                continue;
            }
            if path.is_dir() {
                collect(root, &path, files);
            } else {
                let name = path.strip_prefix(root).unwrap().to_string_lossy();
                files.insert(name.replace('\\', "/"), std::fs::read(&path).unwrap());
            }
        }
    }
    let mut found = BTreeMap::new();
    collect(folder, folder, &mut found);
    found
}

/// What players notice of a load order: the packages and plugins, and which are on.
fn meaning(order: &LoadOrder) -> Vec<String> {
    let mut entries: Vec<_> = order.entries.iter().collect();
    entries.sort_by_key(|entry| entry.priority);
    let words = entries.iter().map(|entry| {
        let plugins: Vec<_> = entry.plugins.iter().map(|p| (&p.file, p.enabled)).collect();
        format!("{} {} {plugins:?}", entry.relative_dir, entry.enabled)
    });
    words.collect()
}

fn names(server: &ManagedServer) -> Vec<&str> {
    let packages = server.packages.iter();
    packages.map(|p| p.entry.relative_dir.as_str()).collect()
}

/// Somebody else applies what waits.
fn applied_by_bo(host: &CoAdminHost) {
    let root = host.data_dir.parent().unwrap();
    execute_apply(
        "co-admin-instance",
        "Friday Server",
        root,
        &host.data_dir,
        "bo's",
    )
    .unwrap();
}

const BOS: &[u8] = b"bo's own version";

fn uploaded_by_bo(host: &CoAdminHost, package: &str) {
    host.stage_by_hand(package);
    write(
        &staged_package_dir(&host.data_dir, package).join("textures/a.dds"),
        BOS,
    );
}

/// What somebody has changed with an editor, and `list` says whether the host has made the
/// list for the players again since, as it does whenever it starts.
fn changed_on_the_host(host: &CoAdminHost, file: &str, list: bool) {
    write(&host.data_dir.join(file), BOS);
    if list {
        let root = host.data_dir.parent().unwrap();
        let order = load_load_order(&host.data_dir).unwrap();
        let (id, name) = ("co-admin-instance", "Friday Server");
        build_manifest(id, name, root, &host.data_dir, &order, &mut None).unwrap();
    }
}

/// Lets an apply go on that waits for it as [`SLOW`].
static HAS_LOOKED: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// For [`in_front_of`]: the host's own answer, and late.
const SLOW: (bool, u16) = (true, 200);

/// Something in front of `host` that answers as `instead` says, for the paths it names. The
/// host gets the request all the same where that is `true`.
async fn in_front_of(host: &CoAdminHost, instead: fn(&str) -> Option<(bool, u16)>) -> String {
    use axum::extract::Request;
    use axum::response::IntoResponse as _;

    let behind = host.address.clone();
    let proxy = move |request: Request| async move {
        let instead = instead(request.uri().path());
        let is_slow = instead == Some(SLOW);
        let instead =
            instead.map(|(passes, code)| (passes, reqwest::StatusCode::from_u16(code).unwrap()));
        if let Some((false, code)) = instead {
            return code.into_response();
        }
        let (parts, body) = request.into_parts();
        let mut headers = parts.headers;
        headers.remove("host");
        let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        let reply = reqwest::Client::new()
            .request(parts.method, format!("{behind}{}", parts.uri))
            .headers(headers)
            .body(body);
        let reply = reply.send().await.unwrap();
        if is_slow {
            HAS_LOOKED.notified().await;
        }
        match instead {
            Some((_, code)) if !is_slow => code.into_response(),
            _ => (reply.status(), reply.bytes().await.unwrap()).into_response(),
        }
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let router = axum::Router::new().fallback(proxy);
        axum::serve(listener, router).await.unwrap();
    });
    address
}

#[tokio::test]
async fn changes_that_wait_are_taken_back_one_after_the_other() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    assert_eq!(app.look().await.undo, None);

    app.turn_off("ModA").await;
    app.edit(move_first("ModC")).await;
    app.remove("ModB").await;
    app.upload("New", &["New/new.esp"]).await;
    let page = app.look().await;
    assert_eq!(names(&page), ["ModC", "ModA", "New"]);
    let last = page.undo.unwrap().change;
    let package = "New".to_string();
    assert_eq!(last, UndoableChange::Upload { package });

    let page = app.undo().await;
    assert_eq!(names(&page), ["ModC", "ModA"]);
    let package = "ModB".to_string();
    assert_eq!(
        page.undo.unwrap().change,
        UndoableChange::Removal { package }
    );
    let page = app.undo().await;
    assert_eq!(names(&page), ["ModC", "ModA", "ModB"]);
    assert_eq!(page.changes.removed, Vec::<String>::new());
    let page = app.undo().await;
    assert_eq!(names(&page), ["ModA", "ModB", "ModC"]);
    assert_eq!(page.changes.disabled, ["ModA"]);
    let page = app.undo().await;
    assert_eq!(page.undo, None);
    // Nor does an order wait that says what the server has already.
    assert_eq!(page.status.pending_changes, None);
}

/// The host deletes the old files at the apply, and the co-admin's own copy loses them at
/// the sync after it.
#[tokio::test]
async fn what_was_applied_comes_back_after_a_sync_too() {
    let host = CoAdminHost::start(THREE).await;
    // Everything in it is in one folder, which an upload may lose.
    let alone = host.data_dir.join("ModA/a.esp");
    std::fs::remove_file(alone).unwrap();
    let state = || {
        let order = load_load_order(&host.data_dir).unwrap();
        (files(&host.data_dir), meaning(&order))
    };
    let app = App::of(&host);
    app.edit(move_first("ModB")).await;
    app.apply().await;
    app.sync().await;
    let first = state();

    app.remove("ModA").await;
    app.upload("ModB", &["ModB/b.esp", "ModB/extra.esp"]).await;
    app.upload("New", &["New/new.esp"]).await;
    app.turn_off("ModC").await;
    app.edit(move_first("New")).await;
    let page = app.apply().await;
    assert_eq!(names(&page), ["New", "ModB", "ModC"]);
    app.sync().await;
    let second = state();
    app.upload("ModC", &["ModC/c.esp", "ModC/d.esp"]).await;
    // It is off, so that no player has it.
    app.edit(turn("ModC", true)).await;
    app.undo().await;
    app.undo().await;
    app.remove("New").await;
    app.apply().await;
    app.sync().await;

    app.undo().await;
    let page = app.undo().await;
    assert_eq!(names(&page), ["ModB", "ModA", "ModC"]);
    let change = |of: &[lerevar_core::admin::StagedPackage]| -> Vec<String> {
        of.iter().map(|package| package.name.clone()).collect()
    };
    assert_eq!(change(&page.changes.added), ["ModA"]);
    assert_eq!(change(&page.changes.replaced), ["ModB"]);
    assert_ne!(state(), first, "players notice nothing before an apply");

    // Thrown away, it is there to be taken back again.
    let seen = page.seen;
    let page = app.history.discard(&app.client, &seen).await;
    let page = page.unwrap().unwrap();
    assert!(matches!(
        page.undo.unwrap().change,
        UndoableChange::Apply { .. }
    ));
    app.undo().await;
    app.apply().await;
    app.sync().await;
    assert_eq!(state(), second);
    app.undo().await;
    app.undo().await;
    app.undo().await;
    app.apply().await;
    assert_eq!(state(), first);

    assert!(app.put_aside().is_dir());
    let left = |folder: &Path| std::fs::read_dir(folder).unwrap().count();
    let joined = app.joined.clone();
    let put_aside = app.put_aside();
    drop(app);
    assert_eq!(left(&put_aside), 0);
    write(&put_aside.join("left/behind.esp"), b"");
    let config = LerevarConfig {
        synced_instances: Some(vec![joined]),
        ..LerevarConfig::default()
    };
    lerevar_core::admin_client::undo::delete_all(&config);
    assert!(!put_aside.exists());
}

#[tokio::test]
async fn what_cannot_come_back_is_not_applied_before_the_co_admin_agrees() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    // Players do not get what is off.
    app.turn_off("ModA").await;
    app.apply().await;
    app.sync().await;
    app.remove("ModA").await;
    app.remove("ModB").await;

    let left = || std::fs::read_dir(app.put_aside()).unwrap().count();
    let seen = app.look().await.seen;
    let apply_without_a_copy = |agreed| app.history.apply(&app.client, &seen, None, agreed);
    let agreed = ["ModA".to_string()];
    for (answer, gone) in [
        (app.try_apply(&[]).await, &["ModA"][..]),
        (apply_without_a_copy(&[]).await, &["ModA", "ModB"]),
        // It is about more than what they have agreed to.
        (apply_without_a_copy(&agreed).await, &["ModA", "ModB"]),
    ] {
        let answer = answer.unwrap();
        assert_eq!(answer.made, None);
        assert_eq!(answer.gone, gone);
        assert!(host.data_dir.join("ModA").is_dir());
    }
    assert_eq!(left(), 0, "nothing is kept for what was not done");
    let agreed = app.try_apply(&["ModA"]);
    let page = agreed.await.unwrap().made.unwrap().unwrap();
    assert!(!host.data_dir.join("ModA").exists());
    let UndoableChange::Apply { gone, .. } = page.undo.unwrap().change else {
        panic!("the apply is what can be taken back");
    };
    assert_eq!(gone, ["ModA"]);
    assert_eq!(left(), 1);
    assert_eq!(names(&app.undo().await), ["ModB", "ModC"]);
}

#[tokio::test]
async fn only_what_the_host_had_is_sent_back_and_only_once() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    app.remove("ModA").await;
    app.remove("ModB").await;
    app.apply().await;

    let mut put_aside = std::fs::read_dir(app.put_aside()).unwrap();
    let plugin = put_aside.next().unwrap().unwrap().path().join("ModB/b.esp");
    let old = std::fs::read(&plugin).unwrap();
    std::fs::remove_file(&plugin).unwrap();
    std::fs::write(&plugin, old.to_ascii_uppercase()).unwrap();
    let problem = app.try_undo().await.unwrap_err();
    assert!(problem.message.contains("changed b.esp"), "{problem}");
    let staged = || load_pending(&host.data_dir).unwrap().staged;
    let first = staged();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].name, "ModA");

    std::fs::write(&plugin, old).unwrap();
    let page = app.undo().await;
    assert_eq!(names(&page), ["ModA", "ModB", "ModC"]);
    assert_eq!(staged()[0], first[0]);
}

#[tokio::test]
async fn what_somebody_else_does_stays() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    app.turn_off("ModA").await;
    host.somebody_else_turns_off("ModC");
    let page = app.undo().await;
    assert_eq!(page.changes.disabled, ["ModC"]);

    app.remove("ModB").await;
    app.apply().await;
    host.stage_by_hand("ModB");
    let theirs = load_pending(&host.data_dir).unwrap();
    let problem = app.try_undo().await.unwrap_err();
    assert_eq!(problem.kind, AdminProblemKind::Conflict);
    assert!(
        problem.message.contains("bo has uploaded ModB"),
        "{problem}"
    );
    assert_eq!(load_pending(&host.data_dir).unwrap(), theirs);
    // It can be done once that is out of the way.
    clear_staging(&host.data_dir).unwrap();
    assert_eq!(names(&app.undo().await), ["ModA", "ModB", "ModC"]);
}

#[tokio::test]
async fn what_somebody_else_has_applied_or_thrown_away_is_not_offered() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    app.remove("ModA").await;
    let before = app.apply().await.undo;

    app.turn_off("ModB").await;
    clear_staging(&host.data_dir).unwrap();
    assert_eq!(app.look().await.undo, before);
    // Also where what they threw away was the way back.
    app.undo().await;
    assert_eq!(app.look().await.undo, None);
    clear_staging(&host.data_dir).unwrap();
    assert_eq!(app.look().await.undo, before);

    app.undo().await;
    applied_by_bo(&host);
    let page = app.look().await;
    assert_eq!(names(&page), ["ModA", "ModB", "ModC"]);
    assert_eq!(page.undo, None);

    // Between two looks.
    app.remove("ModC").await;
    let step = app.look().await.undo.unwrap();
    applied_by_bo(&host);
    let problem = app.undo_step(&step.id).await.unwrap_err();
    assert!(problem.message.contains("any more"), "{problem}");
    assert_eq!(app.look().await.undo, None);
    let mut pending = load_pending(&host.data_dir).unwrap();
    assert!(pending.is_empty());

    // Nor is an upload that they have taken out.
    app.upload("New", &["New/new.esp"]).await;
    pending = load_pending(&host.data_dir).unwrap();
    pending.remove_staged("New").unwrap();
    pending.mark_removal("ModA");
    save_pending(&host.data_dir, &pending).unwrap();
    std::fs::remove_dir_all(staged_package_dir(&host.data_dir, "New")).unwrap();
    let problem = app.try_undo().await.unwrap_err();
    assert!(problem.message.contains("any more"), "{problem}");
    assert_eq!(app.look().await.undo, None);
}

/// A proxy in front of the host gives up on an apply that takes long, and the host goes on.
#[tokio::test]
async fn an_apply_without_an_answer_can_be_taken_back() {
    let host = CoAdminHost::start(THREE).await;
    let gives_up = |path: &str| (path == "/admin/apply").then_some((true, 504));
    let app = App::at(&host, &in_front_of(&host, gives_up).await);
    app.sync().await;
    app.remove("ModA").await;
    app.upload("New", &["New/new.esp"]).await;
    let problem = app.try_apply(&[]).await.unwrap_err();
    assert_eq!(problem.kind, AdminProblemKind::NoAnswer);
    assert!(!host.data_dir.join("ModA").exists());
    assert_eq!(names(&app.undo().await), ["ModA", "ModB", "ModC"]);
}

/// From then on it is theirs, and an undo here could take some of it back.
#[tokio::test]
async fn an_apply_cannot_be_taken_back_once_somebody_else_has_applied_something() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    app.upload("Off", &["Off/off.esp"]).await;
    app.turn_off("Off").await;
    app.upload("ModB", &["ModB/b.esp", "ModB/extra.esp"]).await;
    let step = app.apply().await.undo.unwrap();
    // The host tells nothing of the files of a package that is off.
    uploaded_by_bo(&host, "Off");
    applied_by_bo(&host);
    let problem = app.undo_step(&step.id).await.unwrap_err();
    assert!(problem.message.contains("any more"), "{problem}");
    assert_eq!(app.look().await.undo, None);
    assert!(load_pending(&host.data_dir).unwrap().is_empty());

    // Nor after the next one of one's own, which can be.
    uploaded_by_bo(&host, "ModB");
    applied_by_bo(&host);
    app.sync().await;
    app.upload("ModB", &["ModB/mine.esp"]).await;
    app.apply().await;
    assert_eq!(app.undo().await.undo, None);
    app.sync().await;
    app.apply().await;
    let theirs = host.data_dir.join("ModB/textures/a.dds");
    assert_eq!(std::fs::read(theirs).unwrap(), BOS);
}

/// The host makes the list for the players again whenever it starts.
#[tokio::test]
async fn an_apply_can_be_taken_back_until_the_mods_are_changed_on_the_host_itself() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    app.remove("ModA").await;
    let step = app.apply().await.undo;
    // No mod is in there.
    changed_on_the_host(&host, "readme.txt", true);
    assert_eq!(app.look().await.undo, step);
    app.turn_off("ModC").await;
    changed_on_the_host(&host, "ModB/by-hand.esp", true);
    let page = app.undo().await;
    assert_eq!(page.changes.disabled, Vec::<String>::new());
    assert_eq!(page.undo, None);
}

/// It is still there to be taken for that of whoever comes next.
#[tokio::test]
async fn an_apply_that_failed_is_not_taken_for_somebody_elses() {
    let host = CoAdminHost::start(THREE).await;
    let fails = |path: &str| (path == "/admin/apply").then_some((false, 500));
    let app = App::at(&host, &in_front_of(&host, fails).await);
    app.sync().await;
    app.upload("ModB", &["ModB/b.esp", "ModB/mine.esp"]).await;
    let problem = app.try_apply(&[]).await.unwrap_err();
    assert_eq!(problem.kind, AdminProblemKind::HostFailed);
    uploaded_by_bo(&host, "ModB");
    app.look().await;
    applied_by_bo(&host);
    assert_eq!(app.look().await.undo, None);
}

/// By then the host has changed what players get, without an apply that it could name.
#[tokio::test]
async fn an_apply_that_failed_at_its_end_ends_the_undo_of_the_one_before_it() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    app.remove("ModA").await;
    app.apply().await;
    app.turn_off("ModC").await;
    let last_apply = host.data_dir.join(".lerevar/last-apply");
    let can_be_noted = |yes: bool| {
        let mut permissions = std::fs::metadata(&last_apply).unwrap().permissions();
        permissions.set_readonly(!yes);
        std::fs::set_permissions(&last_apply, permissions).unwrap();
    };
    can_be_noted(false);
    let problem = app.try_apply(&[]).await.unwrap_err();
    assert_eq!(problem.kind, AdminProblemKind::HostFailed);
    app.look().await;
    can_be_noted(true);
    assert_eq!(app.apply().await.undo, None);
    app.turn_off("ModB").await;
    app.apply().await;
    assert_eq!(app.undo().await.undo, None);
}

#[tokio::test]
async fn what_was_there_before_a_loss_that_was_agreed_to_comes_back() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    let old = files(&host.data_dir.join("ModA"));
    let replace = |file: &'static str| {
        let app = &app;
        async move { app.upload("ModA", &[file]).await }
    };
    replace("ModA/two.esp").await;
    app.apply().await;
    // The player has not synced, so that this computer knows only the first.
    replace("ModA/three.esp").await;
    let answer = app.try_apply(&["ModA"]).await.unwrap();
    assert_eq!(answer.gone, ["ModA"]);
    let page = answer.made.unwrap().unwrap();
    assert_eq!(names(&page), ["ModA", "ModB", "ModC"]);
    app.undo().await;
    app.try_apply(&["ModA"])
        .await
        .unwrap()
        .made
        .unwrap()
        .unwrap();
    assert_eq!(files(&host.data_dir.join("ModA")), old);
}

#[tokio::test]
async fn an_upload_over_what_came_back_does_not_lose_it() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    app.remove("ModA").await;
    app.remove("ModB").await;
    app.apply().await;
    app.undo().await;
    app.upload("ModA", &["ModA/another.esp"]).await;
    let page = app.undo().await;
    assert_eq!(names(&page), ["ModB", "ModC"]);
    assert_eq!(names(&app.undo().await), ["ModA", "ModB", "ModC"]);
}

/// One request without an id, and one with what is none.
#[tokio::test]
async fn an_apply_gets_an_id_if_it_brings_none() {
    let host = CoAdminHost::start(THREE).await;
    let http = reqwest::Client::new();
    let mut ids = Vec::new();
    for given in [None, Some("../not-an-id")] {
        let mut request = http.post(format!("{}/admin/apply", host.address));
        if let Some(given) = given {
            request = request.header(APPLY_ID_HEADER, given);
        }
        let reply = request.bearer_auth(&host.token).send().await.unwrap();
        assert!(reply.status().is_success());
        ids.push(read_load_order(&host.data_dir).unwrap().last_apply.unwrap());
    }
    assert!(ids.iter().all(|id| uuid::Uuid::parse_str(id).is_ok()));
    assert_ne!(ids[0], ids[1]);
}

/// Its size alone does not say that it is what the host has.
#[tokio::test]
async fn a_changed_copy_is_no_copy() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    let own = host.root.join("joined/data/ModA/a.esp");
    let changed = std::fs::read(&own).unwrap().to_ascii_uppercase();
    std::fs::remove_file(&own).unwrap();
    std::fs::write(&own, changed).unwrap();
    app.remove("ModA").await;
    let answer = app.try_apply(&[]).await.unwrap();
    assert_eq!((answer.made, answer.gone), (None, vec!["ModA".to_string()]));
    assert!(host.data_dir.join("ModA").is_dir());
}

#[tokio::test]
async fn an_upload_that_is_taken_back_leaves_what_was_there_before_it() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    // The host keeps only the last of them.
    app.upload("New", &["New/one.esp"]).await;
    app.upload("new", &["New/two.esp"]).await;
    let page = app.undo().await;
    assert_eq!(names(&page), ["ModA", "ModB", "ModC"]);
    assert_eq!(page.undo, None);

    app.remove("ModA").await;
    app.upload("ModA", &["ModA/other.esp"]).await;
    let page = app.undo().await;
    assert_eq!(page.changes.removed, ["ModA"]);
    assert_eq!(names(&app.undo().await), ["ModA", "ModB", "ModC"]);
}

#[tokio::test]
async fn what_an_older_host_cannot_take_back_does_not_stand_in_the_way() {
    let host = CoAdminHost::start(THREE).await;
    let knows_no_keep = |path: &str| path.ends_with("/keep").then_some((false, 404));
    let app = App::at(&host, &in_front_of(&host, knows_no_keep).await);
    app.turn_off("ModC").await;
    app.remove("ModA").await;
    let problem = app.try_undo().await.unwrap_err();
    assert_eq!(problem.kind, AdminProblemKind::Unsupported);
    let page = app.undo().await;
    assert_eq!(page.changes.disabled, Vec::<String>::new());
    assert_eq!(page.changes.removed, ["ModA"]);
}

/// The removal cannot be taken back once the files are gone, and the apply can when it is done.
#[tokio::test]
async fn an_apply_that_stopped_halfway_is_finished_before_it_is_taken_back() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    app.remove("ModA").await;
    std::fs::rename(host.data_dir.join("ModA"), host.root.join("deleted")).unwrap();
    let problem = app.try_undo().await.unwrap_err();
    assert_eq!(problem.kind, AdminProblemKind::Conflict);
    assert!(problem.message.contains("Apply again"), "{problem}");
    app.apply().await;
    assert_eq!(names(&app.undo().await), ["ModA", "ModB", "ModC"]);
}

#[tokio::test]
async fn another_server_at_the_address_gets_nothing_of_the_one_before() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    app.remove("ModA").await;
    let step = app.apply().await.undo.unwrap();
    let another = Some("another".to_string());
    host.context.sync_host.lock().unwrap().hosting_instance_id = another;
    let problem = app.undo_step(&step.id).await.unwrap_err();
    assert!(problem.message.contains("any more"), "{problem}");
    assert!(load_pending(&host.data_dir).unwrap().is_empty());
    assert_eq!(app.look().await.undo, None);
}

#[tokio::test]
async fn the_old_files_of_the_last_five_applies_are_kept() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    for version in 0..6 {
        app.upload("ModA", &[&format!("ModA/{version}.esp")]).await;
        app.apply().await;
        app.sync().await;
    }
    assert_eq!(std::fs::read_dir(app.put_aside()).unwrap().count(), 5);
    let mut page = app.look().await;
    for _ in 0..5 {
        assert!(page.undo.is_some());
        page = app.undo().await;
    }
    assert_eq!(page.undo, None);
}

/// Does the same as [`uploaded_by_bo`] and [`applied_by_bo`] while an old file is sent.
struct BoIsFaster(Arc<CoAdminHost>, AtomicBool);

impl EventSink for BoIsFaster {
    fn emit(&self, _: &'static str, payload: serde_json::Value) {
        if payload["step"] == "sending" && !self.1.swap(true, Ordering::SeqCst) {
            uploaded_by_bo(&self.0, "ModB");
            applied_by_bo(&self.0);
        }
    }
}

#[tokio::test]
async fn nothing_goes_over_what_somebody_else_applies_while_old_files_are_sent() {
    let host = Arc::new(CoAdminHost::start(THREE).await);
    let app = App::of(&host);
    app.sync().await;
    app.upload("ModB", &["ModB/mine.esp"]).await;
    let step = app.apply().await.undo.unwrap();
    let sink = Arc::new(BoIsFaster(host.clone(), AtomicBool::new(false)));
    let undone = app
        .history
        .undo(&app.client, &step.id, &app.uploads, sink.clone(), "undo");
    let problem = undone.await.unwrap_err();
    assert!(sink.1.load(Ordering::SeqCst));
    assert!(problem.message.contains("any more"), "{problem}");
    assert!(load_pending(&host.data_dir).unwrap().is_empty());
    assert_eq!(app.look().await.undo, None);
}

/// The next apply tells the players of it, whoever asks for that.
#[tokio::test]
async fn what_was_changed_on_the_host_itself_is_not_taken_for_ones_own_later() {
    let change = |host: &CoAdminHost| {
        changed_on_the_host(host, "ModB/textures/by-hand.dds", false);
    };
    let delete = |host: &CoAdminHost| {
        std::fs::remove_dir_all(host.data_dir.join("ModB")).unwrap();
    };
    let bring = |host: &CoAdminHost| changed_on_the_host(host, "ModA/theirs.esp", false);
    type ByHand = dyn Fn(&CoAdminHost);
    let by_hand: [(&str, bool, &ByHand); 4] = [
        ("changed", false, &change),
        ("changed while it was off", true, &change),
        ("deleted", false, &delete),
        ("brought", false, &bring),
    ];
    for (what, is_off, by_hand) in by_hand {
        let host = CoAdminHost::start(THREE).await;
        let app = App::of(&host);
        app.sync().await;
        app.remove("ModA").await;
        app.upload("ModB", &["ModB/b.esp"]).await;
        app.apply().await;
        if is_off {
            app.turn_off("ModB").await;
            app.apply().await;
        }
        by_hand(&host);
        if is_off {
            app.edit(turn("ModB", true)).await;
        }
        // The host takes no load order while a mod is missing from it.
        app.upload("New", &["New/new.esp"]).await;
        app.apply().await;
        assert_eq!(app.undo().await.undo, None, "{what}");
    }
}

/// The host tells nothing of a mod that is off, so that it seems to change when it is turned on.
#[tokio::test]
async fn turning_a_new_mod_on_leaves_the_applies_before_it() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    app.upload("New", &["New/new.esp"]).await;
    app.turn_off("New").await;
    let first = app.apply().await.undo;
    app.edit(turn("New", true)).await;
    app.apply().await;
    assert_eq!(app.undo().await.undo, first);
    assert_eq!(names(&app.undo().await), ["ModA", "ModB", "ModC"]);
}

/// Also after the very first one, before which there is none to name.
#[tokio::test]
async fn the_host_refuses_what_is_based_on_an_earlier_apply() {
    let host = CoAdminHost::start(THREE).await;
    let http = reqwest::Client::new();
    let discard = |expected: String| {
        let request = http.post(format!("{}/admin/discard", host.address));
        let request = request.header(EXPECTED_APPLY_HEADER, expected);
        let reply = request.bearer_auth(&host.token).send();
        async { reply.await.unwrap().status().as_u16() }
    };
    assert_eq!(discard(String::new()).await, 200);
    applied_by_bo(&host);
    assert_eq!(discard(String::new()).await, 412);
    assert_eq!(discard("bo's".to_string()).await, 200);
}

/// Neither of the two can be told from the other.
#[tokio::test]
async fn a_change_on_the_host_itself_is_not_taken_for_an_apply_that_failed() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    app.upload("ModB", &["ModB/b.esp"]).await;
    let step = app.apply().await.undo.unwrap();
    app.upload("New", &["New/new.esp"]).await;
    let staged = staged_package_dir(&host.data_dir, "New");
    std::fs::rename(staged, host.root.join("lost")).unwrap();
    let problem = app.try_apply(&[]).await.unwrap_err();
    assert_eq!(problem.kind, AdminProblemKind::HostFailed);
    // No apply that follows would show it in a mod.
    let mut order = load_load_order(&host.data_dir).unwrap();
    order.entries[0].priority = 1_000;
    save_load_order(&host.data_dir, &order).unwrap();
    assert_eq!(app.undo().await.undo, None);
    let problem = app.undo_step(&step.id).await.unwrap_err();
    assert!(problem.message.contains("any more"), "{problem}");

    app.turn_off("ModC").await;
    app.apply().await;
    assert_eq!(app.undo().await.undo, None);
}

/// The page also looks by itself, now and then.
#[tokio::test]
async fn a_look_at_the_server_during_an_apply_loses_nothing() {
    let host = CoAdminHost::start(THREE).await;
    let slow = |path: &str| (path == "/admin/apply").then_some(SLOW);
    let app = App::at(&host, &in_front_of(&host, slow).await);
    app.sync().await;
    app.remove("ModA").await;
    HAS_LOOKED.notify_one();
    let first = app.apply().await.undo;
    app.turn_off("ModC").await;
    let last_apply = || read_load_order(&host.data_dir).unwrap().last_apply;
    let before = last_apply();
    let look = async {
        while last_apply() == before {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        app.look().await;
        app.turn_off("ModB").await;
        HAS_LOOKED.notify_one();
    };
    let applied = tokio::time::timeout(Duration::from_secs(60), async {
        tokio::join!(app.apply(), look).0
    });
    let page = applied.await.unwrap();
    let edit = turn("ModB", false);
    assert_eq!(page.undo.unwrap().change, UndoableChange::Edit { edit });
    let page = app.undo().await;
    let last = page.undo.unwrap().change;
    assert!(matches!(last, UndoableChange::Apply { .. }), "{last:?}");
    assert_eq!(app.undo().await.undo, first);
}

/// The host drops what had taken the apply back for the upload.
#[tokio::test]
async fn an_apply_can_be_taken_back_again_once_an_upload_in_its_place_is_gone() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    app.remove("ModA").await;
    app.upload("New", &["New/new.esp"]).await;
    let step = app.apply().await.undo;
    app.undo().await;
    app.upload("New", &["New/two.esp"]).await;
    assert_eq!(app.undo().await.undo, step);
    assert_eq!(names(&app.undo().await), ["ModA", "ModB", "ModC"]);

    app.upload("ModA", &["ModA/another.esp"]).await;
    let page = app.look().await;
    let staged_at = Some(page.changes.added[0].staged_at.as_str());
    let page = app.history.remove(&app.client, "ModA", staged_at).await;
    assert_eq!(page.unwrap().unwrap().undo, step);
    assert_eq!(names(&app.undo().await), ["ModA", "ModB", "ModC"]);
}
