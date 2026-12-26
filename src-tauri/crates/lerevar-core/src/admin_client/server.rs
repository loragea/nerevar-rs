//! The server on a host as its co-admins see and change it.
//!
//! Every change goes to the staging area on the host, except where a function
//! says otherwise, and comes back as the state that follows from it. Two
//! co-admins may work at once, so a change is sent with the state it was based
//! on: an edit of the load order is made again on top of what somebody else
//! has changed, and an apply or a discard, which would take their changes
//! along, is refused.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Serialize;
use sha2::{Digest as _, Sha256};
use ts_rs::TS;

use super::client::{AdminClient, Response, Takes};
use super::host_text::{host_name, host_words, is_shown_as, with_clean_names};
use super::load_order::{order_after_apply, plugin_order, LoadOrderEdit, Names};
use super::problem::{AdminProblem, AdminProblemKind};
use super::undo::{OrderChange, UndoStep};
use crate::admin::{
    AdminLoadOrder, AdminPendingChanges, AdminPendingReply, AdminStatus, StagedPackage,
};
use crate::instance_data::{LoadOrder, LoadOrderEntry};

const STATUS_ROUTE: &str = "/admin/status";
const LOAD_ORDER_ROUTE: &str = "/admin/load-order";
const DOWNLOAD_PAGE_ROUTE: &str = "/admin/download-page";

pub(super) async fn read_status(client: &AdminClient) -> Result<AdminStatus, AdminProblem> {
    client.get(STATUS_ROUTE).await?.into_success()?.parse()
}

/// How often an edit is made again because somebody else was faster.
const EDIT_ATTEMPTS: usize = 5;

/// More than any mod list has. Every list a host sends is held to one of these
/// before anything is worked out from it.
const MAX_PACKAGES: usize = 3_000;
const MAX_PLUGINS: usize = 20_000;

/// Starts [`ServerState::seen`] for a host that names no revision.
const UNREVISED: &str = "unrevised-";

/// What a host says about its server at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerState {
    pub status: AdminStatus,
    pub load_order: AdminLoadOrder,
}

impl ServerState {
    pub async fn read(client: &AdminClient) -> Result<Self, AdminProblem> {
        let mut attempts = 0;
        loop {
            attempts += 1;
            let status = read_status(client).await?;
            let load_order: AdminLoadOrder = client
                .get(LOAD_ORDER_ROUTE)
                .await?
                .into_success()?
                .parse()?;
            // Somebody changed something between the two.
            if status.revision != load_order.revision && attempts < EDIT_ATTEMPTS {
                continue;
            }
            check_size(&load_order, status.pending_changes.as_ref())?;
            return Ok(Self { status, load_order });
        }
    }

    /// Names this state, for asking later whether it is still there.
    pub fn seen(&self) -> String {
        if let Some(revision) = &self.load_order.revision {
            return revision.clone();
        }
        let state = serde_json::to_vec(&(&self.load_order, &self.status.pending_changes));
        format!("{UNREVISED}{}", digest(&state.unwrap_or_default()))
    }

    pub(super) fn order_after_apply(&self) -> LoadOrder {
        order_after_apply(&self.load_order, self.status.pending_changes.as_ref())
    }

    /// Whether the host is still at this state, as far as it cannot tell so
    /// itself: one that names no revision is read again. Asked right before a
    /// change, this leaves the moment between the two.
    async fn is_still_there(&self, client: &AdminClient) -> Result<bool, AdminProblem> {
        Ok(self.load_order.revision.is_some() || Self::read(client).await?.seen() == self.seen())
    }

    fn with_clean_names(&self) -> Result<Self, String> {
        Ok(Self {
            status: with_clean_names(&self.status)?,
            load_order: with_clean_names(&self.load_order)?,
        })
    }

    /// The state once the host has taken `order`, from what it answered.
    fn after_staging(mut self, order: LoadOrder, reply: AdminPendingReply) -> Self {
        self.status.pending_changes = reply.pending_changes;
        self.status.revision = reply.revision.clone();
        // Not if the host found that it changes nothing.
        let changes = self.status.pending_changes.as_ref();
        self.load_order.pending = changes.and_then(|c| c.has_load_order.then_some(order));
        self.load_order.revision = reply.revision;
        self
    }
}

fn check_size(
    load_order: &AdminLoadOrder,
    changes: Option<&AdminPendingChanges>,
) -> Result<(), AdminProblem> {
    let AdminLoadOrder {
        current,
        pending,
        plugin_order,
        package_checksums,
        ..
    } = load_order;
    let staged = changes.map_or(&[][..], |changes| &changes.staged);
    let mut packages = vec![
        staged.len(),
        changes.map_or(0, |c| c.removals.len()),
        package_checksums.len(),
    ];
    let mut plugins = vec![
        plugin_order.len(),
        staged.iter().map(|package| package.plugins.len()).sum(),
    ];
    for order in [Some(current), pending.as_ref()].into_iter().flatten() {
        packages.push(order.entries.len());
        plugins.push(order.entries.iter().map(|entry| entry.plugins.len()).sum());
        plugins.push(order.content_order.as_ref().map_or(0, Vec::len));
    }
    if packages.iter().all(|count| *count <= MAX_PACKAGES)
        && plugins.iter().all(|count| *count <= MAX_PLUGINS)
    {
        return Ok(());
    }
    Err(AdminProblem::new(
        AdminProblemKind::HostFailed,
        format!(
            "The host lists more than {MAX_PACKAGES} packages or {MAX_PLUGINS} plugins, which no \
             mod list has."
        ),
    ))
}

/// An edit of the load order that the host has staged.
pub struct StagedEdit<T> {
    /// What `edit` returned.
    pub made: T,
    /// The state before the edit, with what somebody else may have changed.
    pub before: ServerState,
    pub order: LoadOrder,
    /// The host's answer, an [`AdminPendingReply`].
    pub reply: Response,
}

/// Has `edit` change the load order the next apply would start from, and
/// stages the result. If somebody else changes something meanwhile, `edit` is
/// called again with what is there then.
pub async fn stage_edit<T>(
    client: &AdminClient,
    edit: impl Fn(&mut LoadOrder, &ServerState) -> Result<T, AdminProblem>,
) -> Result<StagedEdit<T>, AdminProblem> {
    for _ in 0..EDIT_ATTEMPTS {
        let before = ServerState::read(client).await?;
        let mut order = before.order_after_apply();
        let made = edit(&mut order, &before)?;
        let revision = before.load_order.revision.as_deref();
        if !before.is_still_there(client).await? {
            continue;
        }
        let answer = client
            .post_json(LOAD_ORDER_ROUTE, &order, revision)
            .await?
            .into_success();
        match answer {
            Ok(reply) => {
                return Ok(StagedEdit {
                    made,
                    before,
                    order,
                    reply,
                })
            }
            Err(problem) if problem.kind == AdminProblemKind::Changed => continue,
            Err(problem) => return Err(problem),
        }
    }
    Err(outdated())
}

pub(super) fn outdated() -> AdminProblem {
    AdminProblem::new(
        AdminProblemKind::Changed,
        "Somebody else is changing the same server, so nothing was done.",
    )
}

/// Everything the co-admin page shows of a server.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ManagedServer {
    pub status: AdminStatus,
    /// Names the state shown. An apply and a discard take it back, so that
    /// they do only what was on the screen.
    pub seen: String,
    /// The packages as they would be after an apply, in load order.
    pub packages: Vec<ManagedPackage>,
    /// The plugins as the game would load them after an apply.
    pub plugin_order: Vec<String>,
    /// Whether the host sorts the plugins itself.
    pub plugins_sorted_by_host: bool,
    pub changes: ApplyChanges,
    /// What this app can take back next. Only an [`UndoHistory`](super::undo::UndoHistory)
    /// fills it in.
    pub undo: Option<UndoStep>,
    #[serde(skip)]
    pub(super) published: Published,
}

/// Names what players get, for telling whether it is still the same.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Published {
    /// [`AdminLoadOrder::last_apply`].
    pub(super) by: Option<String>,
    /// A digest of the load order. A host may also change without an apply, by hand.
    order: String,
    /// The checksum of each package on the server. Of one that is off, the host tells none.
    pub(super) packages: BTreeMap<String, Option<String>>,
}

impl Published {
    fn of(load_order: &AdminLoadOrder) -> Self {
        let there = load_order.current.entries.iter();
        let checksums = load_order.package_checksums.iter();
        let without = there.map(|entry| (entry.relative_dir.clone(), None));
        let with = checksums.map(|(package, sum)| (package.clone(), Some(sum.clone())));
        Self {
            by: load_order.last_apply.clone(),
            order: digest(&serde_json::to_vec(&load_order.current).unwrap_or_default()),
            packages: without.chain(with).collect(),
        }
    }
}

fn digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ManagedPackage {
    pub entry: LoadOrderEntry,
    pub state: ManagedPackageState,
    /// When it was uploaded, for one that waits for an apply. [`remove_package`]
    /// takes it, to take back that upload and nothing else.
    pub staged_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ManagedPackageState {
    /// On the server.
    Installed,
    /// Uploaded, and on the server from the next apply on.
    New,
    /// On the server, and replaced by an upload at the next apply.
    Replaced,
}

/// What an apply would change for the players.
#[derive(Debug, Clone, Default, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ApplyChanges {
    pub added: Vec<StagedPackage>,
    pub replaced: Vec<StagedPackage>,
    pub removed: Vec<String>,
    pub enabled: Vec<String>,
    pub disabled: Vec<String>,
    /// The fewest packages that have to move to get from the old order to the
    /// new one.
    pub moved: Vec<String>,
    pub plugins_enabled: Vec<PackagePlugin>,
    pub plugins_disabled: Vec<PackagePlugin>,
    /// Whether the plugins that stay are loaded in another order.
    pub plugins_reordered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PackagePlugin {
    pub package: String,
    pub plugin: String,
}

impl ManagedServer {
    fn of(state: ServerState) -> Result<Self, AdminProblem> {
        let seen = state.seen();
        // An address is checked where it is parsed, and may be longer.
        let download_page = state.status.tes3mp_download_page.clone();
        // A sentence, which may be longer than a name.
        let server_down = state.status.tes3mp_server_down.clone().map(|mut down| {
            down.since = host_name(&down.since);
            down.last_start_error = down.last_start_error.as_deref().map(host_words);
            down
        });
        let published = Published::of(&state.load_order);
        let mut state = state
            .with_clean_names()
            .map_err(|error| AdminProblem::new(AdminProblemKind::HostFailed, error))?;
        state.status.tes3mp_download_page = download_page;
        state.status.tes3mp_server_down = server_down;

        let order = state.order_after_apply();
        let changes = apply_changes(&state, &order);
        let waiting: HashMap<&str, (ManagedPackageState, &str)> = [
            (ManagedPackageState::New, &changes.added),
            (ManagedPackageState::Replaced, &changes.replaced),
        ]
        .into_iter()
        .flat_map(|(state, list)| {
            list.iter()
                .map(move |package| (package.name.as_str(), (state, package.staged_at.as_str())))
        })
        .collect();
        let mut packages: Vec<ManagedPackage> = order
            .entries
            .iter()
            .map(|entry| {
                let waiting = waiting.get(entry.relative_dir.as_str());
                ManagedPackage {
                    state: waiting.map_or(ManagedPackageState::Installed, |(state, _)| *state),
                    staged_at: waiting.map(|(_, staged_at)| staged_at.to_string()),
                    entry: entry.clone(),
                }
            })
            .collect();
        packages.sort_by_key(|package| package.entry.priority);
        Ok(Self {
            seen,
            packages,
            plugin_order: plugin_order(&order, &state.load_order.plugin_order),
            plugins_sorted_by_host: order.content_order.is_none(),
            changes,
            undo: None,
            published,
            status: state.status,
        })
    }
}

fn apply_changes(state: &ServerState, after: &LoadOrder) -> ApplyChanges {
    let mut changes = ApplyChanges::default();
    if let Some(pending) = &state.status.pending_changes {
        (changes.replaced, changes.added) = pending
            .staged
            .iter()
            .cloned()
            .partition(|package| package.replaces_existing);
        changes.removed.clone_from(&pending.removals);
    }

    let mut before: Vec<_> = state.load_order.current.entries.iter().collect();
    before.sort_by_key(|entry| entry.priority);
    let mut now: Vec<_> = after.entries.iter().collect();
    now.sort_by_key(|entry| entry.priority);

    let mut place_before: HashMap<String, usize> = HashMap::new();
    for (place, entry) in before.iter().enumerate() {
        let dir = entry.relative_dir.to_ascii_lowercase();
        place_before.entry(dir).or_insert(place);
    }

    // Where each package that stays was before, in the order they have now.
    let mut old_places = Vec::new();
    for entry in &now {
        let dir = entry.relative_dir.to_ascii_lowercase();
        let place = place_before.get(&dir).copied();
        if let Some(place) = place {
            old_places.push((place, &entry.name));
        }
        // A new package comes in with everything on, unless somebody has
        // turned it off since the upload.
        let old = place.map(|place| before[place]);
        if entry.enabled != old.is_none_or(|old| old.enabled) {
            let list = if entry.enabled {
                &mut changes.enabled
            } else {
                &mut changes.disabled
            };
            list.push(entry.name.clone());
        }
        let were_off = Names::of(
            old.iter()
                .flat_map(|old| &old.plugins)
                .filter(|plugin| !plugin.enabled)
                .map(|plugin| &plugin.file),
        );
        for plugin in &entry.plugins {
            if plugin.enabled != were_off.has(&plugin.file) {
                continue;
            }
            let list = if plugin.enabled {
                &mut changes.plugins_enabled
            } else {
                &mut changes.plugins_disabled
            };
            list.push(PackagePlugin {
                package: entry.name.clone(),
                plugin: plugin.file.clone(),
            });
        }
    }
    let places: Vec<usize> = old_places.iter().map(|(place, _)| *place).collect();
    let stay = longest_rising(&places);
    changes.moved = old_places
        .iter()
        .enumerate()
        .filter(|(index, _)| !stay.contains(index))
        .map(|(_, (_, name))| (*name).clone())
        .collect();

    let host_order = &state.load_order.plugin_order;
    let old_plugins = plugin_order(&state.load_order.current, host_order);
    let new_plugins = plugin_order(after, host_order);
    let common = |of: &[String], other: &[String]| -> Vec<String> {
        let other = Names::of(other);
        of.iter()
            .filter(|name| other.has(name))
            .map(|name| name.to_ascii_lowercase())
            .collect()
    };
    changes.plugins_reordered = state.load_order.current.content_order.is_none()
        != after.content_order.is_none()
        || common(&old_plugins, &new_plugins) != common(&new_plugins, &old_plugins);
    changes
}

/// The indexes of a longest subsequence of `values` that only rises. The rest
/// is what has to move.
pub(super) fn longest_rising(values: &[usize]) -> HashSet<usize> {
    // `ends[n]`: the index of the lowest value that a run of n + 1 can end with so far;
    // `before[i]`: what comes before it in such a run.
    let mut ends: Vec<usize> = Vec::new();
    let mut before = vec![None; values.len()];
    for (index, value) in values.iter().enumerate() {
        let length = ends.partition_point(|&end| values[end] < *value);
        before[index] = length.checked_sub(1).map(|last| ends[last]);
        match ends.get_mut(length) {
            Some(end) => *end = index,
            None => ends.push(index),
        }
    }
    let mut run = HashSet::new();
    let mut next = ends.last().copied();
    while let Some(index) = next {
        run.insert(index);
        next = before[index];
    }
    run
}

/// A change that was made, and the server after it, or why that could not be
/// read. The change is not undone by the latter, so it is no failure of it.
pub type Made = Result<ManagedServer, AdminProblem>;

pub async fn read_server(client: &AdminClient) -> Result<ManagedServer, AdminProblem> {
    ManagedServer::of(ServerState::read(client).await?)
}

/// What an edit led to.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EditedServer {
    pub server: ManagedServer,
    /// Whether somebody else had changed something since `seen`. The edit was
    /// made on top of it, and the page now shows theirs too.
    pub changed_by_others: bool,
}

/// Makes `edit` on the load order. `seen` is the state its author looked at.
pub async fn edit_server(
    client: &AdminClient,
    seen: &str,
    edit: &LoadOrderEdit,
) -> Result<EditedServer, AdminProblem> {
    let (edited, _) = edit_telling(client, seen, edit).await?;
    Ok(edited)
}

/// [`edit_server`], and what it did to the load order.
pub(super) async fn edit_telling(
    client: &AdminClient,
    seen: &str,
    edit: &LoadOrderEdit,
) -> Result<(EditedServer, OrderChange), AdminProblem> {
    let staged = stage_edit(client, |order, state| {
        edit.make(order, &state.load_order.plugin_order)
            .map_err(|reason| match state.seen() == seen {
                true => AdminProblem::local(reason),
                false => AdminProblem::new(AdminProblemKind::Changed, reason),
            })
    })
    .await?;
    let changed_by_others = staged.before.seen() != seen;
    let before = staged.before.order_after_apply();
    let host_order = &staged.before.load_order.plugin_order;
    let change = OrderChange::new(before, staged.order.clone(), host_order);
    let reply: AdminPendingReply = staged.reply.parse()?;
    let after = staged.before.after_staging(staged.order, reply);
    check_size(&after.load_order, after.status.pending_changes.as_ref())?;
    let edited = EditedServer {
        server: ManagedServer::of(after)?,
        changed_by_others,
    };
    Ok((edited, change))
}

/// Takes back the upload of `package` that was `staged_at`, or marks the package
/// on the server for removal at the next apply if that is `None`.
///
/// The host has one request for both, and which of them it does depends on what
/// is staged by then. So this looks first, and is refused if the upload is not
/// the one that was on the screen. Other changes do not stand in its way.
pub async fn remove_package(
    client: &AdminClient,
    package: &str,
    staged_at: Option<&str>,
) -> Result<Made, AdminProblem> {
    remove_telling(client, package, staged_at).await?;
    Ok(read_server(client).await)
}

/// [`remove_package`], and what it did to the load order.
pub(super) async fn remove_telling(
    client: &AdminClient,
    package: &str,
    staged_at: Option<&str>,
) -> Result<OrderChange, AdminProblem> {
    for _ in 0..EDIT_ATTEMPTS {
        let state = ServerState::read(client).await?;
        let changes = state.status.pending_changes.iter();
        let upload = changes
            .flat_map(|changes| &changes.staged)
            .find(|upload| is_shown_as(&upload.name, package));
        if upload.map(|upload| host_name(&upload.staged_at)).as_deref() != staged_at {
            return Err(outdated());
        }
        let mut on_the_server = state.load_order.current.entries.iter();
        let name = match upload {
            Some(upload) => &upload.name,
            None => on_the_server
                .find(|entry| is_shown_as(&entry.relative_dir, package))
                .map(|entry| &entry.relative_dir)
                .ok_or_else(outdated)?,
        };
        is_one_segment(name)?;
        if !state.is_still_there(client).await? {
            continue;
        }
        let revision = state.load_order.revision.as_deref();
        let answer = client
            .delete(&format!("/admin/packages/{name}"), revision)
            .await?
            .into_success();
        let is_another = |entry: &LoadOrderEntry| !entry.relative_dir.eq_ignore_ascii_case(name);
        match answer {
            Ok(_) => {
                let before = state.order_after_apply();
                let mut after = before.clone();
                after.entries.retain(is_another);
                let host_order = &state.load_order.plugin_order;
                return Ok(OrderChange::new(before, after, host_order));
            }
            Err(problem) if problem.kind == AdminProblemKind::Changed => continue,
            Err(problem) => return Err(problem),
        }
    }
    Err(outdated())
}

/// Refuses a name from the host that would lead out of the route it is put in.
pub(super) fn is_one_segment(name: &str) -> Result<(), AdminProblem> {
    if name.contains('/') || name == "." || name == ".." {
        let name = host_name(name);
        return Err(AdminProblem::local(format!(
            "{name} is not the name of a package."
        )));
    }
    Ok(())
}

/// Publishes what is staged, if it is still what `seen` names.
pub async fn apply_changes_seen(client: &AdminClient, seen: &str) -> Result<Made, AdminProblem> {
    apply_as(client, seen, &uuid::Uuid::new_v4().to_string()).await
}

/// [`apply_changes_seen`], as the apply `id`.
pub(super) async fn apply_as(
    client: &AdminClient,
    seen: &str,
    id: &str,
) -> Result<Made, AdminProblem> {
    let revision = still_there(client, seen).await?;
    client.apply(revision, id).await?.into_success()?;
    Ok(read_server(client).await)
}

/// Throws away what is staged, if it is still what `seen` names.
pub async fn discard_changes_seen(client: &AdminClient, seen: &str) -> Result<Made, AdminProblem> {
    let revision = still_there(client, seen).await?;
    client
        .post("/admin/discard", revision)
        .await?
        .into_success()?;
    Ok(read_server(client).await)
}

/// The revision to send with a request that is about the state `seen` names. A
/// host that names none is asked whether it is still at that state.
async fn still_there<'a>(
    client: &AdminClient,
    seen: &'a str,
) -> Result<Option<&'a str>, AdminProblem> {
    if !seen.starts_with(UNREVISED) {
        return Ok(Some(seen));
    }
    if ServerState::read(client).await?.seen() == seen {
        Ok(None)
    } else {
        Err(outdated())
    }
}

/// Restarts the game server, which throws everyone out of it. At once.
pub async fn restart_server(client: &AdminClient) -> Result<Made, AdminProblem> {
    client
        .post_long("/admin/restart", None, Takes::AStart)
        .await?
        .into_success()?;
    Ok(read_server(client).await)
}

/// Points players to `address` for the server's TES3MP, or to no page if it is
/// empty. At once.
pub async fn set_download_page(client: &AdminClient, address: &str) -> Result<Made, AdminProblem> {
    let reply = match address.trim() {
        "" => client.delete(DOWNLOAD_PAGE_ROUTE, None).await?,
        address => {
            client
                .post_json(
                    DOWNLOAD_PAGE_ROUTE,
                    &serde_json::json!({ "address": address }),
                    None,
                )
                .await?
        }
    };
    reply.into_success()?;
    Ok(read_server(client).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_one_package_shows_as_one_that_moved() {
        // Places before, in the order of now: the second went to the end.
        assert_eq!(longest_rising(&[0, 2, 3, 4, 1]).len(), 4);
        assert!(!longest_rising(&[0, 2, 3, 4, 1]).contains(&4));
        assert_eq!(longest_rising(&[]).len(), 0);
    }
}
