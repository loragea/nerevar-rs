//! A host with one co-admin, in this process: the router `lerevar-host` serves,
//! on a free port, over an instance in a temporary directory.

#![allow(dead_code)] // each test binary uses its own part of this

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lerevar_core::admin::{
    add_admin, load_pending, save_pending, staged_package_dir, StagedPackage,
    EXPECTED_REVISION_HEADER, ROLE_ADMIN,
};
use lerevar_core::instance_data::{
    build_manifest, load_load_order, scan_and_merge_load_order, PackageKind,
};
use lerevar_core::lerevar_server::state::ServerContext;
use lerevar_core::lerevar_server::{router, serve, try_bind};
use lerevar_core::reporter::{CollectingEventSink, EventSink};
use lerevar_core::sync_host::{new_shared_hosting_manifest_cache, new_shared_sync_host};

pub struct CoAdminHost {
    pub root: PathBuf,
    pub data_dir: PathBuf,
    pub address: String,
    pub token: String,
    /// What the host logs, one entry per event.
    pub journal: Arc<CollectingEventSink>,
    /// The host's own state, to hold up what it does.
    pub context: Arc<ServerContext>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for CoAdminHost {
    fn drop(&mut self) {
        self.server.abort();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A directory of its own for one test, which the test removes.
pub fn scratch(label: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "lerevar-{label}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

pub fn write(path: &Path, contents: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// A zip archive with these files in it.
pub fn zip(files: &[&str]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for name in files {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer
            .write_all(format!("payload of {name}").as_bytes())
            .unwrap();
    }
    writer.finish().unwrap().into_inner()
}

impl CoAdminHost {
    /// Hosts packages with these names and plugins, all enabled, in this order.
    pub async fn start(packages: &[(&str, &[&str])]) -> Self {
        Self::start_with(packages, |ctx, _| ctx).await
    }

    /// The same with what `more` gives the host, which is told where the instance is.
    pub async fn start_with(
        packages: &[(&str, &[&str])],
        more: impl FnOnce(ServerContext, &Path) -> ServerContext,
    ) -> Self {
        let root = scratch("co-admin-host");
        let instance_root = root.join("instance");
        let data_dir = instance_root.join("data");
        write(
            &instance_root.join("tes3mp/tes3mp-server-default.cfg"),
            b"[General]\nhostname = Test\nport = 25565\npassword = swordfish\n",
        );
        write(
            &instance_root.join("tes3mp/server/scripts/config.lua"),
            b"config = {}\n",
        );
        std::fs::create_dir_all(instance_root.join("tes3mp/server/data")).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        // One scan each, so that the order is the one given.
        for (package, plugins) in packages {
            write(&data_dir.join(package).join("textures/a.dds"), b"texture");
            for plugin in *plugins {
                write(&data_dir.join(package).join(plugin), b"plugin payload");
            }
            scan_and_merge_load_order(&data_dir, &mut None).unwrap();
        }
        build_manifest(
            "co-admin-instance",
            "Friday Server",
            &instance_root,
            &data_dir,
            &load_load_order(&data_dir).unwrap(),
            &mut None,
        )
        .unwrap();

        let sync_host = new_shared_sync_host();
        {
            let mut host = sync_host.lock().unwrap();
            host.hosting_instance_id = Some("co-admin-instance".to_string());
            host.hosting_data_dir = Some(data_dir.clone());
            host.hosting_instance_root = Some(instance_root.clone());
            host.hosting_sync_password = Some("swordfish".to_string());
        }
        let journal = Arc::new(CollectingEventSink::default());
        let ctx = ServerContext::builder(sync_host, new_shared_hosting_manifest_cache())
            .with_sink(journal.clone() as Arc<dyn EventSink>);
        let ctx = more(ctx, &instance_root).shared();
        let listener = try_bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let context = ctx.clone();
        let server = tokio::spawn(async move {
            let _ = serve(listener, router(ctx)).await;
        });

        let token = add_admin(&data_dir, "ada", ROLE_ADMIN).unwrap().token;
        Self {
            root,
            data_dir,
            address: format!("http://127.0.0.1:{port}"),
            token,
            journal,
            context,
            server,
        }
    }

    /// The address of the same host as it was before it had revisions: it names
    /// none, and does not know the header that asks for one.
    pub async fn as_an_older_one(&self) -> String {
        use axum::extract::Request;
        use axum::response::IntoResponse as _;

        let behind = self.address.clone();
        let older = move |request: Request| async move {
            let (parts, body) = request.into_parts();
            let mut headers = parts.headers;
            headers.remove(EXPECTED_REVISION_HEADER);
            headers.remove("host");
            let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            let reply = reqwest::Client::new()
                .request(parts.method, format!("{behind}{}", parts.uri))
                .headers(headers)
                .body(body)
                .send()
                .await
                .unwrap();
            let status = reply.status();
            let mut answer: serde_json::Value = reply.json().await.unwrap();
            for field in ["revision", "pluginOrder", "packageChecksums", "lastApply"] {
                answer.as_object_mut().unwrap().remove(field);
            }
            (status, axum::Json(answer)).into_response()
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, axum::Router::new().fallback(older))
                .await
                .unwrap();
        });
        address
    }

    /// Changes the load order as another co-admin would, whose request the
    /// host takes in this moment.
    pub fn somebody_else_turns_off(&self, package: &str) {
        let mut pending = load_pending(&self.data_dir).unwrap();
        let mut order = pending
            .load_order
            .take()
            .unwrap_or_else(|| load_load_order(&self.data_dir).unwrap());
        order
            .entries
            .iter_mut()
            .find(|entry| entry.relative_dir == package)
            .unwrap()
            .enabled = false;
        pending.load_order = Some(order);
        save_pending(&self.data_dir, &pending).unwrap();
    }

    /// Stages a package without files, as an upload that is on record.
    pub fn stage_by_hand(&self, name: &str) {
        std::fs::create_dir_all(staged_package_dir(&self.data_dir, name)).unwrap();
        let mut pending = load_pending(&self.data_dir).unwrap();
        pending.upsert_staged(StagedPackage {
            name: name.to_string(),
            kind: PackageKind::Mod,
            plugins: Vec::new(),
            replaces_existing: false,
            archive_bytes: 0,
            extracted_bytes: 0,
            staged_at: format!("by hand, {}", uuid::Uuid::new_v4()),
            staged_by: "bo".to_string(),
        });
        save_pending(&self.data_dir, &pending).unwrap();
    }

    /// The packages that are on in the staged load order.
    pub fn staged_as_enabled(&self) -> Vec<String> {
        let order = load_pending(&self.data_dir).unwrap().load_order.unwrap();
        order
            .entries
            .into_iter()
            .filter(|entry| entry.enabled)
            .map(|entry| entry.relative_dir)
            .collect()
    }

    pub fn journal_has(&self, event: &str) -> bool {
        self.journal.events().iter().any(|(name, _)| *name == event)
    }
}
