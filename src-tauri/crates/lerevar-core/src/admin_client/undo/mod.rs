//! Taking a co-admin's changes back, as an editor does with Ctrl+Z.
//!
//! The host keeps no history. This app remembers what it has changed on each server since it
//! was opened, and takes the last of it back with changes of its own, which wait on the host
//! like any others. So taking back what was applied reaches the players with the next apply,
//! and whoever does that sees first what it changes.
//!
//! What others have staged since stays. Once somebody else has applied something, no apply of
//! this app is taken back any more: what it would undo may be theirs by then.

mod files;
mod order;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use ts_rs::TS;

use super::client::AdminClient;
use super::host_text::{host_name, is_shown_as};
use super::load_order::{LoadOrderEdit, Names};
use super::problem::{AdminProblem, AdminProblemKind};
use super::server::{
    apply_as, discard_changes_seen, edit_telling, is_one_segment, outdated, read_server,
    remove_package, remove_telling, stage_edit, EditedServer, Made, ManagedServer, Published,
    ServerState,
};
use super::upload::AdminUploads;
use crate::admin::staging::now_rfc3339;
use crate::admin::{says_the_same, StagedPackage};
use crate::data::InstanceConfig;
use crate::reporter::EventSink;

pub use files::delete_all;
pub use order::OrderChange;

use files::{keep, Kept};

/// The files of so many applies are kept. They can be large.
const MOST_APPLIED: usize = 5;

const MOST_WAITING: usize = 100;

/// The change that is taken back next.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UndoStep {
    pub id: String,
    pub change: UndoableChange,
}

/// What a change was, for the page to name it.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum UndoableChange {
    Edit {
        edit: LoadOrderEdit,
    },
    Removal {
        package: String,
    },
    Upload {
        package: String,
    },
    Apply {
        /// RFC 3339.
        at: String,
        /// The packages it deleted that this computer had no copy of. They stay away.
        gone: Vec<String>,
    },
}

/// What came of the wish to apply.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ApplyAnswer {
    /// `None` if nothing was applied yet, since [`Self::gone`] is to be confirmed first.
    pub made: Option<Made>,
    /// The packages that the apply deletes and that nobody can bring back from here.
    pub gone: Vec<String>,
}

#[derive(Debug)]
struct Step {
    id: String,
    change: UndoableChange,
    does: Does,
}

#[derive(Debug)]
enum Does {
    Edit(OrderChange),
    /// Marks a package on the server for removal.
    Removal(String, OrderChange),
    Upload(StagedPackage),
    Apply {
        order: OrderChange,
        /// Packages that the server did not have before.
        added: Vec<String>,
        /// Those that it had, and as it had them.
        kept: Kept,
    },
}

impl Does {
    /// Whether it leaves anything to take back.
    fn is_nothing(&self) -> bool {
        match self {
            Self::Edit(change) => change.is_nothing(),
            Self::Removal(..) | Self::Upload(_) => false,
            Self::Apply { order, added, kept } => {
                added.is_empty() && kept.packages.is_empty() && order.is_nothing()
            }
        }
    }
}

impl Step {
    fn new(change: UndoableChange, does: Does) -> Arc<Self> {
        Arc::new(Self {
            id: uuid::Uuid::new_v4().to_string(),
            change,
            does,
        })
    }
}

/// What this app has done to one server.
#[derive(Default)]
struct History {
    /// What it has applied, for as long as the server is as the last of these has left it.
    applied: Vec<Arc<Step>>,
    /// How many of those, from the last on, have been taken back by what waits now.
    taken_back: usize,
    /// What it has changed since then, all of which waits for an apply.
    waiting: Vec<Arc<Step>>,
    /// The apply that it has asked for, until the server names it as the last one.
    applying: Option<Arc<Step>>,
    /// The uploads it has made, by when they were staged.
    sent: HashMap<String, Sent>,
    last_seen: Option<LastSeen>,
}

struct Sent {
    /// In lowercase.
    package: String,
    /// The step that it took back.
    for_step: Option<String>,
}

struct LastSeen {
    state: String,
    instance: Option<String>,
    published: Published,
}

impl History {
    fn next(&self) -> Option<&Arc<Step>> {
        let last_applied = || {
            let index = self.applied.len().checked_sub(self.taken_back + 1)?;
            self.applied.get(index)
        };
        self.waiting.last().or_else(last_applied)
    }

    fn note(&mut self, step: Arc<Step>) {
        if self.waiting.len() == MOST_WAITING {
            self.waiting.remove(0);
        }
        self.waiting.push(step);
    }

    /// The host drops an upload when there is a next one of the same name.
    fn note_upload(&mut self, upload: &StagedPackage) {
        let is_same = |of: &StagedPackage| of.name.eq_ignore_ascii_case(&upload.name);
        self.waiting
            .retain(|step| !matches!(&step.does, Does::Upload(earlier) if is_same(earlier)));
        self.note_sent(upload, None);
        let package = upload.name.clone();
        let named = UndoableChange::Upload { package };
        self.note(Step::new(named, Does::Upload(upload.clone())));
    }

    fn note_sent(&mut self, upload: &StagedPackage, for_step: Option<&str>) {
        let sent = Sent {
            package: upload.name.to_ascii_lowercase(),
            for_step: for_step.map(str::to_string),
        };
        self.sent.insert(upload.staged_at.clone(), sent);
    }

    /// An upload is gone that stood in the place of one that had taken an apply back. That one
    /// can be sent again.
    fn offer_again(&mut self, package: &str) {
        let package = package.to_ascii_lowercase();
        let sent = self.sent.values().filter(|sent| sent.package == package);
        let steps: Vec<&String> = sent.filter_map(|sent| sent.for_step.as_ref()).collect();
        let first = self
            .applied
            .iter()
            .position(|step| steps.contains(&&step.id));
        if let Some(first) = first {
            self.taken_back = self.taken_back.min(self.applied.len() - 1 - first);
        }
    }

    fn has_removed(&self, package: &str) -> bool {
        self.waiting.iter().any(|step| match &step.does {
            Does::Removal(removed, _) => removed.eq_ignore_ascii_case(package),
            _ => false,
        })
    }

    fn note_applied(&mut self, step: Arc<Step>) {
        self.nothing_waits();
        if step.does.is_nothing() {
            return;
        }
        if self.applied.len() == MOST_APPLIED {
            self.applied.remove(0);
        }
        self.applied.push(step);
    }

    fn nothing_waits(&mut self) {
        self.waiting.clear();
        self.taken_back = 0;
        self.applying = None;
        self.sent.clear();
    }

    fn is_taken_back(&mut self, id: &str) {
        self.waiting.retain(|step| step.id != id);
        if let Some(index) = self.applied.iter().position(|step| step.id == id) {
            self.taken_back = self.applied.len() - index;
        }
    }

    fn forget(&mut self, id: &str) {
        self.waiting.retain(|step| step.id != id);
        self.applied.retain(|step| step.id != id);
        self.taken_back = self.taken_back.min(self.applied.len());
    }

    /// Looks at how the server is now. `ours` says that this app made it so.
    fn look_at(&mut self, server: &ManagedServer, ours: bool) {
        let mut now = LastSeen {
            state: server.seen.clone(),
            instance: server.status.instance_id.clone(),
            published: server.published.clone(),
        };
        let mut before = self.last_seen.take();
        let is_another = |before: &LastSeen| before.instance != now.instance;
        if before.as_ref().is_some_and(is_another) {
            // Another server has got the address.
            *self = Self::default();
            before = None;
        }
        let is_last = |step: &Arc<Step>| now.published.by.as_ref() == Some(&step.id);
        if self.applying.as_ref().is_some_and(is_last) {
            if let Some(step) = self.applying.take() {
                self.note_applied(step);
            }
        } else if let Some(before) = &before {
            if before.published.by != now.published.by {
                // Somebody else has applied what waited.
                self.applied.clear();
                self.nothing_waits();
            } else if before.published != now.published {
                match self.applying {
                    // It may be about to be done.
                    Some(_) => now.published = before.published.clone(),
                    // Somebody has changed it on the host itself.
                    None => self.applied.clear(),
                }
                self.taken_back = self.taken_back.min(self.applied.len());
            }
        }
        let is_changed = before.is_some_and(|before| before.state != now.state);
        if is_changed && !ours && server.status.pending_changes.is_none() {
            // Somebody else has thrown away what waited.
            self.nothing_waits();
        }
        self.last_seen = Some(now);
    }
}

/// What this app has changed on every server since it was opened.
#[derive(Default)]
pub struct UndoHistory {
    /// By address.
    servers: Mutex<HashMap<String, History>>,
}

/// Why a change was not taken back.
enum NotTakenBack {
    /// Nobody can, any more.
    TooLate,
    Problem(AdminProblem),
}

impl From<AdminProblem> for NotTakenBack {
    fn from(problem: AdminProblem) -> Self {
        Self::Problem(problem)
    }
}

impl UndoHistory {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, History>> {
        self.servers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn of<T>(&self, client: &AdminClient, with: impl FnOnce(&mut History) -> T) -> T {
        with(
            self.lock()
                .entry(client.base_url().to_string())
                .or_default(),
        )
    }

    /// `server` with what can be taken back there. Everything that the page gets to see of a
    /// server goes through here.
    pub fn show(&self, client: &AdminClient, server: ManagedServer) -> ManagedServer {
        self.show_as(client, server, false)
    }

    fn show_as(
        &self,
        client: &AdminClient,
        mut server: ManagedServer,
        ours: bool,
    ) -> ManagedServer {
        self.of(client, |history| {
            history.look_at(&server, ours);
            server.undo = history.next().map(|step| UndoStep {
                id: step.id.clone(),
                change: step.change.clone(),
            });
        });
        server
    }

    async fn read(&self, client: &AdminClient) -> Made {
        let server = read_server(client).await?;
        Ok(self.show_as(client, server, true))
    }

    /// [`edit_server`](super::server::edit_server), to be taken back later. So are the others here.
    pub async fn edit(
        &self,
        client: &AdminClient,
        seen: &str,
        edit: &LoadOrderEdit,
    ) -> Result<EditedServer, AdminProblem> {
        let (mut edited, change) = edit_telling(client, seen, edit).await?;
        let named = UndoableChange::Edit { edit: edit.clone() };
        let step = Step::new(named, Does::Edit(change));
        if !step.does.is_nothing() {
            self.of(client, |history| history.note(step));
        }
        edited.server = self.show_as(client, edited.server, true);
        Ok(edited)
    }

    /// An upload that is taken back here can only be uploaded again.
    pub async fn remove(
        &self,
        client: &AdminClient,
        package: &str,
        staged_at: Option<&str>,
    ) -> Result<Made, AdminProblem> {
        let change = remove_telling(client, package, staged_at).await?;
        self.of(client, |history| match staged_at {
            Some(staged_at) => history.waiting.retain(
                |step| !matches!(&step.does, Does::Upload(upload) if upload.staged_at == staged_at),
            ),
            None => {
                let package = package.to_string();
                let named = UndoableChange::Removal {
                    package: package.clone(),
                };
                history.note(Step::new(named, Does::Removal(package, change)));
            }
        });
        Ok(self.read(client).await)
    }

    /// Notes what [`AdminUploads::upload`] has sent.
    pub fn uploaded(&self, client: &AdminClient, upload: &StagedPackage) {
        self.of(client, |history| history.note_upload(upload));
    }

    pub async fn discard(&self, client: &AdminClient, seen: &str) -> Result<Made, AdminProblem> {
        let made = discard_changes_seen(client, seen).await?;
        self.of(client, History::nothing_waits);
        Ok(made.map(|server| self.show_as(client, server, true)))
    }

    /// Applies what is staged, if it is still what `seen` names. The old files of what that
    /// deletes are put aside first, from the server as it was `joined` on this computer. If
    /// some are not there, nothing is applied before the co-admin has `agreed` to lose them.
    pub async fn apply(
        &self,
        client: &AdminClient,
        seen: &str,
        joined: Option<&InstanceConfig>,
        agreed: &[String],
    ) -> Result<ApplyAnswer, AdminProblem> {
        let state = ServerState::read(client).await?;
        if state.seen() != seen {
            return Err(outdated());
        }
        let changes = state.status.pending_changes.clone();
        let (staged, mut deleted) =
            changes.map_or_else(Default::default, |c| (c.staged, c.removals));
        let mut added = Vec::new();
        for upload in staged {
            match upload.replaces_existing {
                true => deleted.push(upload.name),
                false => added.push(upload.name),
            }
        }
        let kept = match joined {
            Some(joined) if !deleted.is_empty() => keep(&deleted, joined).await,
            _ => Kept::default(),
        };
        let comes_back = Names::of(kept.packages.iter().map(|package| &package.relative_dir));
        deleted.retain(|package| !comes_back.has(package));
        let gone: Vec<String> = deleted.iter().map(|package| host_name(package)).collect();
        if gone.iter().any(|package| !agreed.contains(package)) {
            return Ok(ApplyAnswer { made: None, gone });
        }

        let after = state.order_after_apply();
        let order = OrderChange::new(
            state.load_order.current,
            after,
            &state.load_order.plugin_order,
        );
        let named = UndoableChange::Apply {
            at: now_rfc3339(),
            gone: gone.clone(),
        };
        let step = Step::new(named, Does::Apply { order, added, kept });
        match apply_as(client, seen, &step.id).await {
            Ok(made) => {
                self.of(client, |history| {
                    history.nothing_waits();
                    history.applying = Some(step);
                });
                let made = made.map(|server| self.show_as(client, server, true));
                Ok(ApplyAnswer {
                    made: Some(made),
                    gone,
                })
            }
            Err(problem) => {
                use AdminProblemKind::{HostFailed, NoAnswer};
                // What stands before a host may give up on one that goes on applying.
                if matches!(problem.kind, NoAnswer | HostFailed) {
                    self.of(client, |history| history.applying = Some(step));
                }
                Err(problem)
            }
        }
    }

    /// Takes the step back that [`UndoStep::id`] names. For what was applied, old files may
    /// have to be sent: `uploads` does that as `upload_id`, which can be cancelled, and the
    /// rest is then done the next time.
    pub async fn undo(
        &self,
        client: &AdminClient,
        id: &str,
        uploads: &AdminUploads,
        sink: Arc<dyn EventSink>,
        upload_id: &str,
    ) -> Result<Made, AdminProblem> {
        let too_late = || {
            AdminProblem::local(
                "This cannot be taken back here any more, since somebody else has changed it. The \
                 page shows how it is now.",
            )
        };
        self.show(client, read_server(client).await?);
        let step = self.of(client, |history| {
            let mut steps = history.waiting.iter().chain(&history.applied);
            steps.find(|step| step.id == id).cloned()
        });
        let step = step.ok_or_else(too_late)?;
        let done = match &step.does {
            Does::Edit(change) => order_back(client, Some(change)).await,
            Does::Removal(package, change) => removal_back(client, package, change).await,
            Does::Upload(upload) => {
                let done = upload_back(client, upload).await;
                // The host had dropped the mark for the upload.
                let marks = self.of(client, |history| {
                    if done.is_ok() {
                        history.offer_again(&upload.name);
                    }
                    history.has_removed(&upload.name)
                });
                match done {
                    Ok(()) if marks => remove_telling(client, &upload.name, None)
                        .await
                        .map(drop)
                        .map_err(NotTakenBack::Problem),
                    done => done,
                }
            }
            Does::Apply { order, added, kept } => {
                let sending = Sending {
                    uploads,
                    sink,
                    upload_id,
                };
                match self.packages_back(client, id, added, kept, sending).await {
                    Ok(()) => order_back(client, Some(order)).await,
                    Err(problem) => Err(problem.into()),
                }
            }
        };
        match done {
            Ok(()) => self.of(client, |history| history.is_taken_back(id)),
            Err(NotTakenBack::Problem(problem)) => {
                if problem.kind == AdminProblemKind::Unsupported {
                    // It never will be, and stands before what can be taken back.
                    self.of(client, |history| history.forget(id));
                }
                return Err(problem);
            }
            Err(NotTakenBack::TooLate) => {
                self.of(client, |history| history.forget(id));
                return Err(too_late());
            }
        }
        Ok(self.read(client).await)
    }

    /// Stages the packages that an apply deleted, and marks those for removal that it brought.
    async fn packages_back(
        &self,
        client: &AdminClient,
        step: &str,
        added: &[String],
        kept: &Kept,
        sending: Sending<'_>,
    ) -> Result<(), AdminProblem> {
        for package in &kept.packages {
            let name = &package.relative_dir;
            if let Some(there) = self.own_upload(client, name).await? {
                let was_for_it = self.of(client, |history| {
                    let sent = history.sent.get(&there);
                    sent.is_some_and(|sent| sent.for_step.as_deref() == Some(step))
                });
                if was_for_it {
                    // It was sent before, and something went wrong after it.
                    continue;
                }
            }
            let files_in = kept.folder.join(name);
            let (sink, upload_id) = (sending.sink.clone(), sending.upload_id);
            let sent = sending
                .uploads
                .send_back(client, sink, upload_id, files_in, package);
            let upload = sent.await?;
            self.of(client, |history| history.note_sent(&upload, Some(step)));
        }
        for name in added {
            if let Some(staged_at) = self.own_upload(client, name).await? {
                remove_package(client, name, Some(&staged_at)).await??;
            }
            let state = ServerState::read(client).await?;
            let current = state.load_order.current.entries.iter();
            let changes = state.status.pending_changes.as_ref();
            let marked = Names::of(changes.map_or(&[][..], |changes| &changes.removals));
            let there = Names::of(current.map(|entry| &entry.relative_dir));
            if there.has(name) && !marked.has(name) {
                remove_package(client, name, None).await??;
            }
        }
        Ok(())
    }

    /// When this app staged what is staged as `package`. An upload of somebody else is
    /// theirs, and would be lost.
    async fn own_upload(
        &self,
        client: &AdminClient,
        package: &str,
    ) -> Result<Option<String>, AdminProblem> {
        let changes = ServerState::read(client).await?.status.pending_changes;
        let mut staged = changes.into_iter().flat_map(|changes| changes.staged);
        let Some(upload) = staged.find(|upload| upload.name.eq_ignore_ascii_case(package)) else {
            return Ok(None);
        };
        let staged_at = host_name(&upload.staged_at);
        if self.of(client, |history| history.sent.contains_key(&staged_at)) {
            return Ok(Some(staged_at));
        }
        Err(AdminProblem::new(
            AdminProblemKind::Conflict,
            format!(
                "{} has uploaded {} meanwhile, and that waits to be applied. Taking your change \
                 back would throw it away. Apply it first, or take it out of the list.",
                host_name(&upload.staged_by),
                host_name(&upload.name)
            ),
        ))
    }
}

struct Sending<'a> {
    uploads: &'a AdminUploads,
    sink: Arc<dyn EventSink>,
    upload_id: &'a str,
}

/// Takes `change` back in the load order that waits. Without one, only an order that changes
/// nothing any more is taken off the list.
async fn order_back(
    client: &AdminClient,
    change: Option<&OrderChange>,
) -> Result<(), NotTakenBack> {
    let state = ServerState::read(client).await?;
    let now = state.order_after_apply();
    let mut order = now.clone();
    if let Some(change) = change {
        change.take_back(&mut order);
    }
    let changes = state.status.pending_changes.as_ref();
    let only_an_order = changes.is_some_and(|c| c.staged.is_empty() && c.removals.is_empty());
    let leaves_nothing = only_an_order && says_the_same(&order, &state.load_order.current);
    if says_the_same(&order, &now) && !leaves_nothing {
        return Ok(());
    }
    let staged = stage_edit(client, |order, _| {
        if let Some(change) = change {
            change.take_back(order);
        }
        Ok(())
    });
    staged.await?.reply.into_success()?;
    Ok(())
}

async fn removal_back(
    client: &AdminClient,
    package: &str,
    change: &OrderChange,
) -> Result<(), NotTakenBack> {
    let state = ServerState::read(client).await?;
    let changes = state.status.pending_changes.into_iter();
    let mut marked = changes.flat_map(|changes| changes.removals);
    if let Some(name) = marked.find(|name| is_shown_as(name, package)) {
        is_one_segment(&name)?;
        let keep = format!("/admin/packages/{name}/keep");
        client.post(&keep, None).await?.into_success()?;
    } else {
        let mut there = state.load_order.current.entries.iter();
        if !there.any(|entry| is_shown_as(&entry.relative_dir, package)) {
            return Err(NotTakenBack::TooLate);
        }
    }
    order_back(client, Some(change)).await
}

async fn upload_back(client: &AdminClient, upload: &StagedPackage) -> Result<(), NotTakenBack> {
    match remove_package(client, &upload.name, Some(&upload.staged_at)).await {
        Err(problem) if problem.kind == AdminProblemKind::Changed => Err(NotTakenBack::TooLate),
        Err(problem) => Err(problem.into()),
        Ok(_) => order_back(client, None).await,
    }
}
