//! A host with several servers, as the app's co-admin page uses it: where the token
//! of a saved address goes, and what is made of a list that a host sends.

mod co_admin_host;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use co_admin_host::scratch;
use lerevar_core::admin::{
    AdminNewServer, AdminScriptsBack, AdminScriptsChange, AdminServerSettings,
    AdminServerSettingsChange,
};
use lerevar_core::admin_client::scripts::{
    change_scripts, dismiss_problem, read_versions, take_back,
};
use lerevar_core::admin_client::server::restart_server;
use lerevar_core::admin_client::servers::{
    make_server, purge_server, read_servers, remove_server, restore_server, HostServers,
};
use lerevar_core::admin_client::settings::{change_settings, read_settings};
use lerevar_core::admin_client::{
    AdminClient, AdminProblem, AdminProblemKind, SavedHost, SavedHosts,
};
use lerevar_core::data::LerevarConfig;
use serde_json::{json, Value};

const TOKEN: &str = "adas-token";

/// Whoever answers at some paths, with everything they were asked.
struct Stub {
    address: String,
    /// The path and the token of each request.
    asked: Arc<Mutex<Vec<(String, String)>>>,
}

impl Stub {
    /// `answers` are status and body by path. Anything else is an empty 404, and any
    /// other token than `TOKEN` is refused.
    async fn start(answers: &[(&str, u16, Value)]) -> Self {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let heard = asked.clone();
        let answers: HashMap<_, _> = answers
            .iter()
            .map(|(path, status, body)| (path.to_string(), (*status, body.to_string())))
            .collect();
        let handler = move |request: axum::extract::Request| async move {
            let path = request.uri().path().to_string();
            let token = request.headers().get("authorization");
            let token = token.map_or("", |token| token.to_str().unwrap());
            let token = token.trim_start_matches("Bearer ").to_string();
            let known = token == TOKEN;
            heard.lock().unwrap().push((path.clone(), token));
            let (status, body) = match answers.get(&path) {
                _ if !known => (401, json!({"error": "Who are you?"}).to_string()),
                Some(answer) => answer.clone(),
                None => (404, String::new()),
            };
            (axum::http::StatusCode::from_u16(status).unwrap(), body)
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let router = axum::Router::new().fallback(handler);
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self { address, asked }
    }

    fn asked(&self) -> Vec<String> {
        let mut asked = std::mem::take(&mut *self.asked.lock().unwrap());
        asked.dedup();
        asked.into_iter().map(|(path, _)| path).collect()
    }
}

/// The app's saved hosts, in a folder that goes with them.
struct Profile {
    folder: PathBuf,
    hosts: SavedHosts,
}

impl Profile {
    fn new() -> Self {
        let folder = scratch("host-servers");
        let hosts = SavedHosts::beside(&folder.join("config.json"));
        Self { folder, hosts }
    }

    async fn add(&self, address: &str) -> String {
        self.hosts.add(address, address, TOKEN).await.unwrap()
    }

    fn list(&self) -> Vec<SavedHost> {
        self.hosts.list(&LerevarConfig::default()).unwrap()
    }

    /// The address of the first server, as the page of the host shows it.
    fn first(&self, id: &str) -> String {
        let host = self.list().into_iter().find(|host| host.id == id);
        host.unwrap().address.address
    }

    fn save_as_is(&self, hosts: Value) {
        let file = self.folder.join("co-admin-hosts.json");
        std::fs::write(file, json!({ "hosts": hosts }).to_string()).unwrap();
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn status(server_name: Value) -> Value {
    let instance_name = format!("On {}", server_name.as_str().unwrap_or_default());
    json!({
        "hosting": true, "serverName": server_name, "instanceId": "id",
        "instanceName": instance_name, "loadOrder": null, "manifest": null,
        "tes3mpServerRunning": true, "tes3mpServerStartedAt": null, "tes3mpServerDown": null,
        "pendingChanges": null, "tes3mpPluginListStale": false, "tes3mpDownloadPage": null,
        "revision": "1",
    })
}

fn load_order() -> Value {
    json!({
        "current": {"version": 1, "entries": []}, "pending": null, "pluginOrder": [],
        "revision": "1",
    })
}

fn server(name: &str) -> Value {
    json!({
        "name": name, "displayName": format!("On {name}"), "first": name.is_empty(),
        "state": "running", "error": null, "gamePort": 25565, "gameServerRunning": true,
        "createdAt": null, "createdBy": null, "removedAt": null, "removedBy": null,
        "deletable": false, "deletableFrom": null,
    })
}

fn servers(names: &[&str]) -> Value {
    let servers: Vec<_> = names.iter().map(|name| server(name)).collect();
    json!({"canMake": true, "cannotMakeBecause": null, "freePorts": 1, "servers": servers})
}

fn new(name: &str) -> AdminNewServer {
    AdminNewServer {
        name: name.to_string(),
        display_name: "Friday evenings".to_string(),
        password: "guar".to_string(),
        max_players: None,
        copy_of: None,
        with_mods: true,
    }
}

/// The settings of a player who has joined servers, each with its id and address.
fn joined(servers: &[(&str, String)]) -> LerevarConfig {
    let instance = |(id, address): &(&str, String)| {
        serde_json::from_value(json!({
            "id": id, "name": id, "description": "", "path": "", "dataDir": "",
            "remoteHost": address, "remoteSyncPort": 25567,
        }))
        .unwrap()
    };
    LerevarConfig {
        synced_instances: Some(servers.iter().map(instance).collect()),
        ..LerevarConfig::default()
    }
}

fn client(address: &str) -> AdminClient {
    AdminClient::new(address, 0, TOKEN.to_string())
        .unwrap()
        .with_time_limits()
}

#[tokio::test]
async fn the_token_for_one_server_is_good_for_all_of_its_host() {
    let host = Stub::start(&[
        ("/lerevar/friday/admin/status", 200, status(json!("friday"))),
        ("/lerevar/friday/admin/load-order", 200, load_order()),
        ("/lerevar/admin/servers", 200, servers(&["", "friday"])),
        ("/lerevar/admin/status", 200, status(json!(null))),
        ("/lerevar/admin/load-order", 200, load_order()),
        // One step further up there is somebody else.
        ("/admin/servers", 200, servers(&["", "lerevar"])),
    ])
    .await;
    let at = |path: &str| format!("{}{path}", host.address);
    let app = Profile::new();
    let id = app.add(&at("/lerevar/friday")).await;

    assert_eq!(app.first(&id), at("/lerevar"));
    let list = app.hosts.read_servers(&id).await.unwrap();
    assert_eq!(list.address, at("/lerevar"));
    for path in ["/lerevar", "/lerevar/friday"] {
        app.hosts.read_server(&id, &at(path)).await.unwrap();
    }
    let asked = host.asked();
    assert!(asked.contains(&"/lerevar/admin/servers".to_string()));
    assert!(
        asked.iter().all(|path| path.starts_with("/lerevar/")),
        "{asked:?}"
    );

    // The players' servers are found again by their addresses.
    let config = joined(&[
        ("first", at("/lerevar")),
        ("friday", at("/lerevar/friday")),
        ("monday", at("/lerevar/monday")),
        ("above", at("")),
        ("beside", at("/lerevar2")),
        ("deeper", at("/lerevar/friday/x")),
    ]);
    let saved = app.hosts.list(&config).unwrap().remove(0);
    assert_eq!(saved.address.address, at("/lerevar"));
    let found = saved.joined.iter();
    let found: Vec<_> = found
        .map(|joined| (joined.instance_id.as_str(), joined.server.as_str()))
        .collect();
    assert_eq!(
        found,
        [("first", ""), ("friday", "friday"), ("monday", "monday")]
    );
}

/// The address above gets no token on the word of whoever is below it.
#[tokio::test]
async fn the_host_is_above_only_if_the_address_ends_with_the_servers_name() {
    for name in [
        json!(null),
        json!(""),
        json!("monday"),
        json!("riday"),
        json!(".."),
        json!("lerevar/friday"),
        json!("friday/"),
        json!("@evil.example"),
        json!("https://evil.example"),
    ] {
        let host = Stub::start(&[
            ("/lerevar/friday/admin/status", 200, status(name.clone())),
            ("/lerevar/friday/admin/load-order", 200, load_order()),
            ("/lerevar/admin/servers", 200, servers(&["", "friday"])),
        ])
        .await;
        let address = format!("{}/lerevar/friday", host.address);
        let app = Profile::new();
        let id = app.add(&address).await;
        let problem = app.hosts.read_servers(&id).await.unwrap_err();
        assert_eq!(problem.kind, AdminProblemKind::Unsupported);
        assert_eq!(app.first(&id), address, "for {name}");
        let asked = host.asked();
        assert!(
            asked
                .iter()
                .all(|path| path.starts_with("/lerevar/friday/")),
            "for {name}: {asked:?}"
        );
    }
}

/// Only an answer that says so means that the servers are listed elsewhere. A host that
/// does not answer now, or not to this token, is no reason to send it one step up.
#[tokio::test]
async fn the_host_above_is_looked_for_only_if_this_address_has_no_list() {
    for (answer, looked_for) in [
        ((404, json!("")), true),
        (
            (404, json!({"error": "It is at the host's own address."})),
            true,
        ),
        ((401, json!({"error": "Who are you?"})), false),
        ((403, json!({"error": "Not with your role."})), false),
        ((500, json!({"error": "Out of memory."})), false),
        ((502, json!("")), false),
        ((503, json!({"error": "This host serves nothing."})), false),
        ((504, json!("")), false),
    ] {
        let host = Stub::start(&[
            ("/friday/admin/status", 200, status(json!("friday"))),
            ("/friday/admin/load-order", 200, load_order()),
            ("/friday/admin/servers", answer.0, answer.1.clone()),
            ("/admin/servers", 200, servers(&["", "friday"])),
        ])
        .await;
        let app = Profile::new();
        let id = app.add(&format!("{}/friday", host.address)).await;
        let read = app.hosts.read_servers(&id).await;
        assert_eq!(read.is_ok(), looked_for, "after {answer:?}");
        let above = host.asked().contains(&"/admin/servers".to_string());
        assert_eq!(above, looked_for, "after {answer:?}");
    }
}

/// One host may lie below another, each with its own token.
#[tokio::test]
async fn a_joined_server_is_the_nearer_hosts() {
    let at = |path: &str| format!("https://mw.example.org{path}");
    let config = joined(&[
        ("outer", at("")),
        ("inner", at("/inner")),
        ("friday", at("/inner/friday")),
        ("beside", at("/friday")),
    ]);
    let outer = json!({"id": "outer", "address": at(""), "token": TOKEN});
    let inner = json!({"id": "inner", "address": at("/inner"), "token": "another"});
    for hosts in [json!([outer, inner]), json!([inner, outer])] {
        let app = Profile::new();
        app.save_as_is(hosts);
        for host in app.hosts.list(&config).unwrap() {
            let found: Vec<_> = host
                .joined
                .iter()
                .map(|joined| (joined.instance_id.as_str(), joined.server.as_str()))
                .collect();
            let expected = match host.id.as_str() {
                "outer" => [("outer", ""), ("beside", "friday")],
                _ => [("inner", ""), ("friday", "friday")],
            };
            assert_eq!(found, expected, "at {}", host.id);
            for (id, server) in expected {
                let address = [host.address.address.as_str(), server].join("/");
                let address = address.trim_end_matches('/');
                let joined = app.hosts.joined_at(&config, &host.id, address).unwrap();
                assert_eq!(joined.unwrap().id, id, "at {address}");
            }
        }
    }
}

/// What is above may be somebody else's, who knows neither the token nor the server.
#[tokio::test]
async fn an_address_whose_host_does_not_know_it_stays_on_its_own() {
    for above in [
        (401, json!({"error": "no"})),
        (404, json!("")),
        (200, servers(&["", "monday"])),
        (200, json!("Welcome")),
    ] {
        let host = Stub::start(&[
            ("/friday/admin/status", 200, status(json!("friday"))),
            ("/friday/admin/load-order", 200, load_order()),
            ("/admin/servers", above.0, above.1.clone()),
        ])
        .await;
        let app = Profile::new();
        let address = format!("{}/friday", host.address);
        let id = app.add(&address).await;
        assert_eq!(app.first(&id), address, "for {above:?}");
        let read = app.hosts.read_server(&id, &address).await.unwrap();
        assert_eq!(read.status.server_name.as_deref(), Some("friday"));
    }
}

#[tokio::test]
async fn a_host_is_saved_once_whichever_of_its_servers_it_was_added_by() {
    let host = Stub::start(&[
        ("/admin/status", 200, status(json!(null))),
        ("/admin/load-order", 200, load_order()),
        ("/friday/admin/status", 200, status(json!("friday"))),
        ("/friday/admin/load-order", 200, load_order()),
        ("/admin/servers", 200, servers(&["", "friday"])),
    ])
    .await;
    let friday = format!("{}/friday", host.address);
    for [one, other] in [[&host.address, &friday], [&friday, &host.address]] {
        let app = Profile::new();
        let id = app.add(one).await;
        assert_eq!(app.add(other).await, id);
        let list = app.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].address.address, host.address);
        assert_eq!(list[0].server_name.as_deref(), Some("On "));
    }
}

/// An app from before there were several servers has saved the address of one.
#[tokio::test]
async fn an_address_that_was_saved_before_leads_to_its_host() {
    let host = Stub::start(&[
        ("/friday/admin/status", 200, status(json!("friday"))),
        (
            "/friday/admin/servers",
            404,
            json!({"error": "It is at the host's own address."}),
        ),
        ("/admin/servers", 200, servers(&["", "friday"])),
    ])
    .await;
    let app = Profile::new();
    let friday = format!("{}/friday", host.address);
    let saved = json!([{"id": "old", "address": friday, "serverName": "Friday", "token": TOKEN}]);
    app.save_as_is(saved.clone());

    let found = app.hosts.read_servers("old").await.unwrap();
    assert!(found.find("friday").is_some());
    assert_eq!(app.first("old"), host.address);

    // One step from what is in the file, and a step only.
    let mut saved = saved;
    for name in ["evil.example", "monday", "127.0.0.1"] {
        saved[0]["server"] = name.into();
        app.save_as_is(saved.clone());
        assert_eq!(app.first("old"), friday);
    }
}

/// The app from before has saved a server with a token that is revoked by now, so that
/// nothing shows that it is one of a host's.
#[tokio::test]
async fn a_new_token_takes_the_place_of_a_revoked_one() {
    let host = Stub::start(&[
        ("/admin/status", 200, status(json!(null))),
        ("/admin/load-order", 200, load_order()),
        ("/friday/admin/status", 200, status(json!("friday"))),
        ("/friday/admin/load-order", 200, load_order()),
        ("/monday/admin/status", 200, status(json!("monday"))),
        ("/apart/admin/status", 401, json!({"error": "Who are you?"})),
        (
            "/admin/servers",
            200,
            servers(&["", "friday", "monday", "apart"]),
        ),
    ])
    .await;
    let at = |path: &str| format!("{}{path}", host.address);
    let config = joined(&[
        ("friday", at("/friday")),
        ("monday", at("/monday")),
        ("apart", at("/apart")),
        ("elsewhere", "http://mw.example.org/friday".to_string()),
    ]);
    for entered in ["/friday", ""] {
        let app = Profile::new();
        app.save_as_is(json!([
            {"id": "friday", "address": at("/friday"), "token": "revoked",
             "alsoAt": ["http://mw.example.org/friday"]},
            {"id": "monday", "address": at("/monday"), "token": "revoked"},
            // Listed, but what answers there does not take the host's token.
            {"id": "apart", "address": at("/apart"), "token": "of another host"},
        ]));
        assert!(app.hosts.read_servers("friday").await.is_err());
        assert_eq!(app.add(&at(entered)).await, "friday", "at {entered:?}");
        let hosts = app.hosts.list(&config).unwrap();
        let found: Vec<_> = hosts
            .iter()
            .map(|host| (&*host.id, host.joined.iter().map(|one| &*one.instance_id)))
            .map(|(id, joined)| (id, joined.collect::<Vec<_>>()))
            .collect();
        let expected = [
            ("friday", vec!["friday", "monday", "elsewhere"]),
            ("apart", vec!["apart"]),
        ];
        assert_eq!(found, expected, "at {entered:?}");
        assert_eq!(app.first("friday"), host.address);
        app.hosts.read_servers("friday").await.unwrap();
    }

    // Nor are there two of a server whose host cannot say now which it has.
    let host = Stub::start(&[
        ("/friday/admin/status", 200, status(json!("friday"))),
        ("/friday/admin/load-order", 200, load_order()),
        ("/friday/admin/servers", 502, json!("")),
    ])
    .await;
    let friday = format!("{}/friday", host.address);
    let app = Profile::new();
    app.save_as_is(json!([
        {"id": "old", "address": friday, "server": "friday", "token": "revoked"}
    ]));
    assert_eq!(app.add(&friday).await, "old");
    assert_eq!(app.list().len(), 1);
    app.hosts.read_server("old", &friday).await.unwrap();
}

/// The app from before had to be given each server of a host.
#[tokio::test]
async fn a_forgotten_token_is_gone_however_often_its_host_was_saved() {
    let host = Stub::start(&[
        ("/friday/admin/status", 200, status(json!("friday"))),
        ("/monday/admin/status", 200, status(json!("monday"))),
        ("/admin/servers", 200, servers(&["", "friday", "monday"])),
    ])
    .await;
    let at = |path: &str| format!("{}{path}", host.address);
    let config = joined(&[
        ("first", at("")),
        ("friday", at("/friday")),
        ("monday", at("/monday")),
        ("apart", at("/apart")),
    ]);
    for monday in [TOKEN, "revoked"] {
        for opened in ["first", "friday"] {
            let app = Profile::new();
            app.save_as_is(json!([
                {"id": "first", "address": at(""), "token": TOKEN},
                {"id": "friday", "address": at("/friday"), "token": TOKEN},
                {"id": "monday", "address": at("/monday"), "token": monday},
                // On no list, so that it is a host of its own.
                {"id": "apart", "address": at("/apart"), "token": "of another host"},
            ]));
            app.hosts.read_servers(opened).await.unwrap();
            let hosts = app.hosts.list(&config).unwrap();
            let ids: Vec<_> = hosts.iter().map(|host| &*host.id).collect();
            assert_eq!(ids, [opened, "apart"]);
            assert_eq!(hosts[0].joined.len(), 3);
            app.hosts
                .read_servers(opened)
                .await
                .expect("its token is good");

            app.hosts.forget(opened).unwrap();
            let file = std::fs::read_to_string(app.folder.join("co-admin-hosts.json")).unwrap();
            assert!(!file.contains(TOKEN) && !file.contains("revoked"), "{file}");
            assert!(file.contains("of another host"));
        }
    }
}

/// The list of a host may be on its way while the co-admin enters another token.
#[tokio::test]
async fn a_token_that_is_replaced_meanwhile_stays_replaced() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let app = Profile::new();
    let saved = json!([
        {"id": "first", "address": address, "token": TOKEN},
        {"id": "friday", "address": format!("{address}/friday"), "token": TOKEN},
    ]);
    app.save_as_is(saved.clone());
    let file = app.folder.join("co-admin-hosts.json");
    let mut replaced = saved;
    replaced[0]["token"] = "another".into();
    let replaced = json!({ "hosts": replaced }).to_string();
    let answer = move || async move {
        std::fs::write(&file, replaced).unwrap();
        servers(&["", "friday"]).to_string()
    };
    let router = axum::Router::new().route("/admin/servers", axum::routing::get(answer));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    app.hosts.read_servers("first").await.unwrap();
    let file = std::fs::read_to_string(app.folder.join("co-admin-hosts.json")).unwrap();
    assert!(file.contains("another"), "{file}");
}

/// A page may be open while the saved address turns out to be another server's than the
/// first. What is done there must not reach the first, with a password for instance.
#[tokio::test]
async fn what_a_page_asks_for_goes_to_the_address_it_shows_or_nowhere() {
    let host = Stub::start(&[
        ("/friday/admin/status", 200, status(json!("friday"))),
        ("/friday/admin/load-order", 200, load_order()),
        ("/admin/servers", 200, servers(&["", "friday"])),
    ])
    .await;
    let friday = format!("{}/friday", host.address);
    let app = Profile::new();
    app.save_as_is(json!([{"id": "old", "address": friday, "token": TOKEN}]));
    let shown = app.first("old");
    assert_eq!(shown, friday);
    // Above it is nobody yet that the host is known to be.
    assert!(app.hosts.client("old", &host.address).is_err());
    let made_on = |address: &str| {
        let client = app.hosts.host_client("old", address)?;
        Ok::<_, AdminProblem>(client.base_url().to_string())
    };
    assert_eq!(made_on(&friday).unwrap(), friday);

    app.hosts.read_servers("old").await.unwrap();
    assert_eq!(app.first("old"), host.address);
    let client = app.hosts.client("old", &shown).unwrap();
    assert_eq!(client.base_url(), friday);
    app.hosts.read_server("old", &shown).await.unwrap();
    let name = app.list()[0].server_name.clone();
    assert_eq!(
        name.as_deref(),
        Some("On "),
        "still that of the first server"
    );
    let (client, name) = app.hosts.server_on_host("old", &shown).unwrap();
    assert_eq!((client.base_url(), &*name), (&*host.address, "friday"));
    // A server is made on the host, and that is not at this address any more.
    assert!(made_on(&friday).is_err());
    assert_eq!(made_on(&host.address).unwrap(), host.address);

    // Nor is there a way to anywhere else.
    host.asked();
    for address in [
        "",
        "http://evil.example",
        &format!("{}.evil.example", host.address),
        &format!("{}/", host.address),
        &format!("{friday}/x"),
        &format!("{}/admin", host.address),
    ] {
        assert!(app.hosts.client("old", address).is_err(), "{address}");
        assert!(app.hosts.server_on_host("old", address).is_err());
        assert!(made_on(address).is_err(), "{address}");
        assert!(app.hosts.read_server("old", address).await.is_err());
    }
    assert_eq!(host.asked(), Vec::<String>::new());
}

#[tokio::test]
async fn an_older_host_has_one_server_and_no_settings() {
    let host = Stub::start(&[
        ("/lerevar/admin/status", 200, status(json!(null))),
        ("/lerevar/admin/load-order", 200, load_order()),
    ])
    .await;
    let app = Profile::new();
    let address = format!("{}/lerevar", host.address);
    let id = app.add(&address).await;
    let problem = app.hosts.read_servers(&id).await.unwrap_err();
    // What the page takes for a host with one server.
    assert_eq!(problem.kind, AdminProblemKind::Unsupported);
    app.hosts.read_server(&id, &address).await.unwrap();
    let settings = read_settings(&app.hosts.client(&id, &address).unwrap()).await;
    assert_eq!(settings, Ok(None), "and that is no fault");
}

#[tokio::test]
async fn what_a_host_lists_is_cut_short_and_leads_nowhere_else() {
    let long = "x".repeat(100_000);
    let mut list = servers(&[
        "",
        "friday",
        "friday",
        "..",
        "/evil.example",
        "@evil",
        "admin",
    ]);
    list["canMake"] = false.into();
    list["cannotMakeBecause"] = long.clone().into();
    list["servers"][1] = json!({
        "name": "friday", "displayName": format!("\u{202e}{long}"), "first": true,
        "state": "removed", "error": long, "gamePort": null, "gameServerRunning": null,
        "createdAt": "yesterday", "createdBy": long, "removedAt": "2026-05-31T18:00:00Z",
        "removedBy": "ada\n", "deletable": false, "deletableFrom": long,
    });
    let host = Stub::start(&[("/admin/servers", 200, list)]).await;
    let HostServers {
        servers,
        cannot_make_because,
        ..
    } = read_servers(&client(&host.address)).await.unwrap();

    assert!(cannot_make_because.unwrap().chars().count() <= 601);
    let addresses: Vec<_> = servers.iter().map(|one| one.address.clone()).collect();
    let friday = format!("{}/friday", host.address);
    let expected = [
        Some(host.address.clone()),
        Some(friday),
        None,
        None,
        None,
        None,
    ];
    assert_eq!(addresses, expected, "each name once");

    let friday = &servers[1].server;
    assert!(!friday.first, "only the one without a name is");
    assert!(friday.display_name.starts_with('x') && friday.display_name.len() <= 255);
    assert!(friday.error.as_ref().unwrap().chars().count() <= 601);
    assert!(friday.created_by.as_ref().unwrap().len() <= 255);
    assert_eq!(friday.removed_by.as_deref(), Some("ada "));
    assert_eq!(friday.removed_at.as_deref(), Some("2026-05-31T18:00:00Z"));
    assert_eq!((&friday.created_at, &friday.deletable_from), (&None, &None));
    host.asked();

    // Nor does anything that is done to a server.
    let client = client(&host.address);
    for name in ["..", "/evil.example", "@evil", "admin", "friday/../.."] {
        assert!(remove_server(&client, name).await.is_err(), "{name}");
        assert!(restore_server(&client, name).await.is_err(), "{name}");
        assert!(purge_server(&client, name).await.is_err(), "{name}");
        assert!(make_server(&client, &new(name)).await.is_err(), "{name}");
    }
    assert!(
        remove_server(&client, "").await.is_err(),
        "the first server"
    );
    assert_eq!(host.asked(), Vec::<String>::new());
}

#[tokio::test]
async fn a_host_lists_no_more_servers_than_can_be_shown() {
    let names: Vec<_> = (0..1_500).map(|number| format!("s{number}")).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let host = Stub::start(&[("/admin/servers", 200, servers(&names))]).await;
    let list = read_servers(&client(&host.address)).await.unwrap();
    assert_eq!(list.servers.len(), 1_000);
}

/// Behind another address the token would be lost, with the new server's password.
#[tokio::test]
async fn no_request_about_the_servers_follows_a_redirect() {
    let elsewhere = Stub::start(&[]).await;
    let target = elsewhere.address.clone();
    let redirect = move |request: axum::extract::Request| async move {
        let location = format!("{target}{}", request.uri().path());
        axum::response::Redirect::temporary(&location)
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = client(&format!("http://{}", listener.local_addr().unwrap()));
    let router = axum::Router::new().fallback(redirect);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let change = AdminServerSettingsChange {
        password: Some("guar".to_string()),
        ..AdminServerSettingsChange::default()
    };
    let problems = [
        read_servers(&client).await.unwrap_err(),
        make_server(&client, &new("friday")).await.unwrap_err(),
        remove_server(&client, "friday").await.unwrap_err(),
        restore_server(&client, "friday").await.unwrap_err(),
        purge_server(&client, "friday").await.unwrap_err(),
        read_settings(&client).await.unwrap_err(),
        change_settings(&client, &change).await.unwrap_err(),
    ];
    for problem in problems {
        assert_eq!(problem.kind, AdminProblemKind::Redirected);
    }
    assert_eq!(elsewhere.asked(), Vec::<String>::new());
}

/// On a clock that jumps to whatever is waited for next.
#[tokio::test(start_paused = true)]
async fn a_server_may_take_an_hour_to_make_to_restore_and_to_delete() {
    let slow = |request: axum::extract::Request| async move {
        tokio::time::sleep(Duration::from_secs(3600)).await;
        let purge = request.uri().path().ends_with("/purge");
        match request.method().as_str() {
            "POST" if purge => (
                axum::http::StatusCode::OK,
                json!({"name": "friday", "note": null}).to_string(),
            ),
            "POST" => (
                axum::http::StatusCode::CREATED,
                server("friday").to_string(),
            ),
            _ => (axum::http::StatusCode::OK, servers(&[""]).to_string()),
        }
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = client(&format!("http://{}", listener.local_addr().unwrap()));
    let router = axum::Router::new().fallback(slow);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let made = make_server(&client, &new("friday")).await.unwrap();
    assert_eq!(made.address, Some(format!("{}/friday", client.base_url())));
    // It reads through the mods again, and a world is deleted file by file.
    restore_server(&client, "friday").await.unwrap();
    purge_server(&client, "friday").await.unwrap();
    // What is at hand is not waited for that long.
    let problem = read_servers(&client).await.unwrap_err();
    assert_eq!(problem.kind, AdminProblemKind::NoAnswer);
}

/// The host tries scripts for up to 170 seconds, and starts a game with a copy of the world
/// before it.
#[tokio::test(start_paused = true)]
async fn scripts_and_a_restart_are_waited_for_as_long_as_the_host_may_take() {
    let slow = |request: axum::extract::Request| async move {
        let seconds = match (request.method().as_str(), request.uri().path()) {
            ("POST", _) => 170,
            (_, path) if path.contains("script-sources") => 80,
            _ => 0,
        };
        tokio::time::sleep(Duration::from_secs(seconds)).await;
        axum::http::StatusCode::IM_A_TEAPOT
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = client(&format!("http://{}", listener.local_addr().unwrap()));
    let router = axum::Router::new().fallback(slow);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    // The clock goes in steps, so that an answer is read before it jumps to the next limit.
    tokio::spawn(async {
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });

    let none = AdminScriptsChange {
        set: 1,
        scripts: Vec::new(),
    };
    let back = AdminScriptsBack { set: 1, to: 0 };
    let problems = [
        change_scripts(&client, &none).await.unwrap_err(),
        take_back(&client, &back).await.unwrap_err(),
        dismiss_problem(&client).await.unwrap_err(),
        restart_server(&client).await.unwrap_err(),
        read_versions(&client, "https://example.org/a", "")
            .await
            .unwrap_err(),
    ];
    for (number, problem) in problems.iter().enumerate() {
        assert_eq!(
            problem.kind,
            AdminProblemKind::Refused,
            "{number}: {problem}"
        );
    }
}

/// It answers two questions about its sources at a time.
#[tokio::test(start_paused = true)]
async fn a_question_that_a_busy_host_puts_off_is_asked_again() {
    let asked = Arc::new(Mutex::new(0));
    let count = asked.clone();
    // Busy twice, then not, and then for good.
    let host = move || {
        let mut asked = count.lock().unwrap();
        *asked += 1;
        let is_free = *asked == 3;
        async move {
            match is_free {
                true => (axum::http::StatusCode::OK, [("retry-after", "10")], "[]"),
                false => (
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    [("retry-after", "10")],
                    r#"{"error": "The host is busy."}"#,
                ),
            }
        }
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = client(&format!("http://{}", listener.local_addr().unwrap()));
    let router = axum::Router::new().fallback(host);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    // As above.
    tokio::spawn(async {
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });

    let source = "https://example.org/a";
    assert_eq!(read_versions(&client, source, "").await.unwrap(), []);
    let problem = read_versions(&client, source, "").await.unwrap_err();
    assert_eq!(problem.message, "The host is busy.");
    assert_eq!(*asked.lock().unwrap(), 7);
}

#[tokio::test]
async fn a_change_of_settings_has_only_what_changes() {
    let change = AdminServerSettingsChange {
        max_players: Some(8),
        ..AdminServerSettingsChange::default()
    };
    assert_eq!(
        serde_json::to_value(&change).unwrap(),
        json!({"maxPlayers": 8})
    );
    let settings = json!({
        "displayName": "Friday\u{202e}", "displayNameFixedBecause": "x".repeat(100_000),
        "maxPlayers": 8, "hasPassword": true, "waitForRestart": true,
    });
    let host = Stub::start(&[("/admin/settings", 200, settings)]).await;
    let AdminServerSettings {
        display_name,
        display_name_fixed_because,
        listed_publicly,
        ..
    } = change_settings(&client(&host.address), &change)
        .await
        .unwrap();
    assert_eq!(display_name, "Friday");
    assert!(display_name_fixed_because.unwrap().chars().count() <= 601);
    // A host that is older than this setting says nothing of it.
    assert_eq!(listed_publicly, None);
}
