//! The edits a co-admin makes to a host's load order, as pure functions over
//! the document.
//!
//! The host has no "enable this one package" route: `POST /admin/load-order`
//! takes the whole document, the same one the desktop app writes. So each edit
//! is fetch, change, post — and the change is the only part worth reasoning
//! about, which is why it lives here with no HTTP and no filesystem in sight.
//!
//! Effective order is the `priority` field, not the position in `entries`
//! (`instance_data::manifest` sorts by it), so [`reorder`] rewrites both and
//! keeps them agreeing.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::host_text::is_shown_as;
use crate::admin::{AdminLoadOrder, AdminPendingChanges};
use crate::instance_data::{LoadOrder, LoadOrderEntry, PluginEntry};
use crate::openmw_ini_importer::is_archive_file;

/// Gap between adjacent priorities after a reorder, matching what a scan
/// hands out (`merge_scanned_with_data_dir` steps by 10) so a later scan
/// appends above everything rather than colliding.
const PRIORITY_STEP: u32 = 10;

/// Whether `entry` is the one a co-admin means by `key`: its package
/// directory, its display name, or its id, matched case-insensitively.
fn matches(entry: &LoadOrderEntry, key: &str) -> bool {
    let key = key.trim();
    entry.relative_dir.eq_ignore_ascii_case(key)
        || entry.name.eq_ignore_ascii_case(key)
        || entry.id.eq_ignore_ascii_case(key)
}

/// Finds the entry a co-admin means by `name`, preferring a package-directory
/// match over a display-name one over an id.
fn find_entry(order: &LoadOrder, name: &str) -> Option<usize> {
    let name = name.trim();
    let by = |pick: fn(&LoadOrderEntry) -> &str| {
        order
            .entries
            .iter()
            .position(|entry| pick(entry).eq_ignore_ascii_case(name))
    };
    by(|entry| entry.relative_dir.as_str())
        .or_else(|| by(|entry| entry.name.as_str()))
        .or_else(|| by(|entry| entry.id.as_str()))
}

fn unknown(order: &LoadOrder, name: &str) -> String {
    let mut known: Vec<&str> = order
        .entries
        .iter()
        .map(|entry| entry.relative_dir.as_str())
        .collect();
    known.sort_unstable_by_key(|name| name.to_lowercase());
    if known.is_empty() {
        return format!("No package \"{name}\" in the load order, which is empty.");
    }
    format!(
        "No package \"{name}\" in the load order. It holds: {}.",
        known.join(", ")
    )
}

/// The load order an apply would start from: the staged one if there is one,
/// with the uploads in it and the removals out of it.
///
/// This is what the host's own rescan makes of `data/` at an apply, worked out
/// before it. A package that is uploaded and in no load order yet is enabled,
/// at the end. An edit has to start from it as well: the host refuses an order
/// that names a package it is about to delete.
pub fn order_after_apply(
    read: &AdminLoadOrder,
    changes: Option<&AdminPendingChanges>,
) -> LoadOrder {
    let staged = changes.map_or(&[][..], |changes| &changes.staged);
    let removals = changes.map_or(&[][..], |changes| &changes.removals);
    let uploaded = Names::of(staged.iter().map(|package| &package.name));
    let removed = Names::of(removals);
    let current = Names::of(read.current.entries.iter().map(|entry| &entry.relative_dir));
    let stays = |dir: &str| current.has(dir) && !removed.has(dir);

    let mut order = read.pending.as_ref().unwrap_or(&read.current).clone();
    order
        .entries
        .retain(|entry| uploaded.has(&entry.relative_dir) || stays(&entry.relative_dir));
    order.entries.sort_by_key(|entry| entry.priority);

    let mut places: HashMap<String, usize> = HashMap::new();
    for (index, entry) in order.entries.iter().enumerate() {
        places
            .entry(entry.relative_dir.to_ascii_lowercase())
            .or_insert(index);
    }
    let mut ids = EntryIds::of(&order);
    let mut priority = next_priority(&order);

    for entry in &read.current.entries {
        let dir = entry.relative_dir.to_ascii_lowercase();
        if stays(&dir) && !places.contains_key(&dir) {
            places.insert(dir, order.entries.len());
            order.entries.push(LoadOrderEntry {
                id: ids.fresh(&entry.id),
                enabled: true,
                priority,
                ..entry.clone()
            });
            priority = priority.saturating_add(PRIORITY_STEP);
        }
    }
    for package in staged {
        let dir = package.name.to_ascii_lowercase();
        let known = places.get(&dir).copied();
        let turned_off = Names::of(
            known
                .iter()
                .flat_map(|index| &order.entries[*index].plugins)
                .filter(|plugin| !plugin.enabled)
                .map(|plugin| &plugin.file),
        );
        let plugins = package
            .plugins
            .iter()
            .map(|file| PluginEntry {
                file: file.clone(),
                enabled: !turned_off.has(file),
            })
            .collect();
        match known {
            Some(index) => {
                let entry = &mut order.entries[index];
                entry.relative_dir = package.name.clone();
                entry.kind = package.kind;
                entry.plugins = plugins;
            }
            None => {
                places.insert(dir, order.entries.len());
                order.entries.push(LoadOrderEntry {
                    id: ids.fresh(&package.name),
                    name: package.name.clone(),
                    kind: package.kind,
                    relative_dir: package.name.clone(),
                    enabled: true,
                    priority,
                    plugins,
                    tree_checksum: None,
                });
                priority = priority.saturating_add(PRIORITY_STEP);
            }
        }
    }
    order
}

/// Names to look up in any case. The lists come from the host and can be long,
/// so nothing here searches one of them for each entry of another.
#[derive(Debug, Default)]
pub(super) struct Names(HashSet<String>);

impl Names {
    pub(super) fn of<T: AsRef<str>>(names: impl IntoIterator<Item = T>) -> Self {
        let lowercase = |name: T| name.as_ref().to_ascii_lowercase();
        Self(names.into_iter().map(lowercase).collect())
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.0.contains(&name.to_ascii_lowercase())
    }

    /// Whether `name` was not there before.
    pub(super) fn add(&mut self, name: &str) -> bool {
        self.0.insert(name.to_ascii_lowercase())
    }
}

/// Turns `name` on or off, returning the package directory it resolved to.
pub fn set_enabled(order: &mut LoadOrder, name: &str, enabled: bool) -> Result<String, String> {
    let index = find_entry(order, name).ok_or_else(|| unknown(order, name))?;
    order.entries[index].enabled = enabled;
    Ok(order.entries[index].relative_dir.clone())
}

/// One change to a load order, as somebody means it rather than as the
/// document that results. It can be made again on an order that somebody else
/// has changed meanwhile, where a whole document would undo their change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum LoadOrderEdit {
    SetPackageEnabled {
        package: String,
        enabled: bool,
    },
    /// Puts a package right behind another one, or first.
    MovePackage {
        package: String,
        after: Option<String>,
    },
    SetPluginEnabled {
        package: String,
        plugin: String,
        enabled: bool,
    },
    /// Puts a plugin right behind another one, or first. From then on the
    /// order of the plugins is the co-admins' and not the host's.
    MovePlugin {
        plugin: String,
        after: Option<String>,
    },
    /// Leaves the order of the plugins to the host again.
    SortPluginsOnHost,
}

impl LoadOrderEdit {
    /// Makes the change. `host_order` is [`AdminLoadOrder::plugin_order`].
    pub fn make(&self, order: &mut LoadOrder, host_order: &[String]) -> Result<(), String> {
        let gone = |name: &str| format!("\"{name}\" is not in the load order any more.");
        let package_at = |order: &LoadOrder, name: &str| {
            position(order.entries.iter().map(|entry| &entry.relative_dir), name).ok_or(gone(name))
        };
        match self {
            Self::SetPackageEnabled { package, enabled } => {
                let index = package_at(order, package)?;
                order.entries[index].enabled = *enabled;
            }
            Self::MovePackage { package, after } => {
                order.entries.sort_by_key(|entry| entry.priority);
                let from = package_at(order, package)?;
                let entry = order.entries.remove(from);
                let to = match after {
                    Some(after) => package_at(order, after)? + 1,
                    None => 0,
                };
                order.entries.insert(to, entry);
                renumber(&mut order.entries);
            }
            Self::SetPluginEnabled {
                package,
                plugin,
                enabled,
            } => {
                let index = package_at(order, package)?;
                let plugins = &mut order.entries[index].plugins;
                let index = position(plugins.iter().map(|entry| &entry.file), plugin)
                    .ok_or(gone(plugin))?;
                plugins[index].enabled = *enabled;
            }
            Self::MovePlugin { plugin, after } => {
                let on = plugin_order(order, host_order);
                // One that is off keeps its place for when it is on again.
                let mut known = Names::of(&on);
                let mut on = on.into_iter();
                let mut names = Vec::new();
                for (index, name) in order.content_order.iter().flatten().enumerate() {
                    if known.add(name) {
                        names.extend(on.by_ref().take(index.saturating_sub(names.len())));
                        names.push(name.clone());
                    }
                }
                names.extend(on);
                let from = position(&names, plugin).ok_or(gone(plugin))?;
                let name = names.remove(from);
                let to = match after {
                    Some(after) => position(&names, after).ok_or(gone(after))? + 1,
                    None => 0,
                };
                names.insert(to, name);
                order.content_order = Some(names);
            }
            Self::SortPluginsOnHost => order.content_order = None,
        }
        Ok(())
    }
}

/// Where the name is that the page shows as `shown`.
fn position<T: AsRef<str>>(
    names: impl IntoIterator<Item = T, IntoIter: Clone>,
    shown: &str,
) -> Option<usize> {
    let mut names = names.into_iter();
    names
        .clone()
        .position(|name| name.as_ref().eq_ignore_ascii_case(shown))
        .or_else(|| names.position(|name| is_shown_as(name.as_ref(), shown)))
}

/// The game's own plugins, for a host that does not say which it has.
const GAME_PLUGINS: [&str; 3] = ["Morrowind.esm", "Tribunal.esm", "Bloodmoon.esm"];

/// The enabled plugins of `order` in the order the game would load them, the
/// game's own among them.
///
/// An order somebody has set is followed as the host follows it: a plugin it
/// does not name comes last. Otherwise the host sorts by what each plugin
/// depends on, which only it can read; `host_order` is its last result, and a
/// plugin that is newer than that is put behind those of its own sort.
pub fn plugin_order(order: &LoadOrder, host_order: &[String]) -> Vec<String> {
    let mut entries: Vec<&LoadOrderEntry> = order.entries.iter().filter(|e| e.enabled).collect();
    entries.sort_by_key(|entry| entry.priority);
    let of_packages: Vec<&str> = entries
        .iter()
        .flat_map(|entry| &entry.plugins)
        .filter(|plugin| plugin.enabled && !is_archive_file(&plugin.file))
        .map(|plugin| plugin.file.as_str())
        .collect();
    let known_to_host = Names::of(host_order);
    let of_the_game: Vec<&str> = GAME_PLUGINS
        .into_iter()
        .filter(|name| match host_order {
            [] => order.base_game_data.is_some(),
            _ => known_to_host.has(name),
        })
        .collect();

    let on = Names::of(of_packages.iter().chain(&of_the_game));
    let mut placed = Names::default();
    let known = order.content_order.as_deref().unwrap_or(host_order);
    let mut names: Vec<String> = known
        .iter()
        .filter(|name| on.has(name) && placed.add(name))
        .cloned()
        .collect();

    // The game's own come first where nobody says otherwise, and last in an
    // order that somebody made without them, as at the host.
    if order.content_order.is_some() {
        let rest = of_packages.into_iter().chain(of_the_game);
        names.extend(rest.filter(|name| placed.add(name)).map(str::to_string));
        return names;
    }
    let mut rest: [Vec<String>; 3] = Default::default();
    for name in of_the_game.into_iter().chain(of_packages) {
        if placed.add(name) {
            rest[plugin_sort(name)].push(name.to_string());
        }
    }
    // From the back, so that the places in front stay what they are.
    for (sort, new) in rest.into_iter().enumerate().rev() {
        let last = names.iter().rposition(|name| plugin_sort(name) <= sort);
        let at = last.map_or(0, |index| index + 1);
        names.splice(at..at, new);
    }
    names
}

/// Masters, then plugins, then what only OpenMW reads, as the host sorts them.
fn plugin_sort(name: &str) -> usize {
    let name = name.to_ascii_lowercase();
    match name.rsplit_once('.').map(|(_, extension)| extension) {
        Some("esm") => 0,
        Some("esp") => 1,
        _ => 2,
    }
}

/// The ids in a load order, to find one that no entry is using.
struct EntryIds {
    taken: HashSet<String>,
    /// Where to go on counting for a name that has been asked for before.
    next: HashMap<String, u32>,
}

impl EntryIds {
    fn of(order: &LoadOrder) -> Self {
        Self {
            taken: order.entries.iter().map(|entry| entry.id.clone()).collect(),
            next: HashMap::new(),
        }
    }

    /// Derived from the package name rather than random, so the same upload
    /// staged twice produces the same document.
    fn fresh(&mut self, package: &str) -> String {
        if self.taken.insert(package.to_string()) {
            return package.to_string();
        }
        let next = self.next.entry(package.to_string()).or_insert(2);
        loop {
            let candidate = format!("{package}-{next}");
            *next += 1;
            if self.taken.insert(candidate.clone()) {
                return candidate;
            }
        }
    }
}

/// Priorities 10, 20, 30 … in the sequence of `entries`.
pub(super) fn renumber(entries: &mut [LoadOrderEntry]) {
    for (index, entry) in entries.iter_mut().enumerate() {
        entry.priority = (index as u32 + 1).saturating_mul(PRIORITY_STEP);
    }
}

fn next_priority(order: &LoadOrder) -> u32 {
    order
        .entries
        .iter()
        .map(|entry| entry.priority)
        .max()
        .unwrap_or(0)
        .saturating_add(PRIORITY_STEP)
}

/// Moves `names` to the front of the load order, in the order given;
/// everything else keeps its relative order behind them.
///
/// Rewrites every priority, which is what makes the result readable: the
/// document that comes back has priorities 10, 20, 30 … in the sequence the
/// game will load them.
pub fn reorder(order: &mut LoadOrder, names: &[String]) -> Result<(), String> {
    // Built beside the document, not in it: a reorder that names something
    // unknown must leave the caller's load order exactly as it found it.
    //
    // Sorted by priority first, because that is the order the host loads them
    // in, which is what "keep their relative order" has to mean.
    let mut rest: Vec<LoadOrderEntry> = order.entries.clone();
    rest.sort_by_key(|entry| entry.priority);

    let mut moved: Vec<LoadOrderEntry> = Vec::with_capacity(names.len());
    for name in names {
        let Some(position) = rest.iter().position(|entry| matches(entry, name)) else {
            return Err(if moved.iter().any(|entry| matches(entry, name)) {
                format!("\"{name}\" is listed twice in the new order.")
            } else {
                unknown(order, name)
            });
        };
        moved.push(rest.remove(position));
    }

    moved.append(&mut rest);
    renumber(&mut moved);
    order.entries = moved;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::StagedPackage;
    use crate::instance_data::{PackageKind, LOAD_ORDER_VERSION};

    fn entry(name: &str, priority: u32, enabled: bool) -> LoadOrderEntry {
        LoadOrderEntry {
            id: format!("id-{name}"),
            name: name.to_string(),
            kind: PackageKind::Mod,
            relative_dir: name.to_string(),
            enabled,
            priority,
            plugins: vec![PluginEntry {
                file: format!("{name}.esp"),
                enabled: true,
            }],
            tree_checksum: None,
        }
    }

    fn order(entries: Vec<LoadOrderEntry>) -> LoadOrder {
        LoadOrder {
            version: LOAD_ORDER_VERSION,
            base_game_data: None,
            content_order: None,
            entries,
        }
    }

    fn staged(name: &str, plugins: &[&str]) -> StagedPackage {
        StagedPackage {
            name: name.to_string(),
            kind: PackageKind::Mod,
            plugins: plugins.iter().map(|p| p.to_string()).collect(),
            replaces_existing: false,
            archive_bytes: 1,
            extracted_bytes: 1,
            staged_at: "2026-09-06T10:00:00+00:00".to_string(),
            staged_by: "ada".to_string(),
        }
    }

    fn sequence(order: &LoadOrder) -> Vec<(String, u32)> {
        order
            .entries
            .iter()
            .map(|entry| (entry.relative_dir.clone(), entry.priority))
            .collect()
    }

    // ---- enable / disable ---------------------------------------------------------

    #[test]
    fn enabling_flips_the_entry_and_touches_nothing_else() {
        let mut doc = order(vec![entry("ModA", 10, false), entry("ModB", 20, true)]);
        assert_eq!(set_enabled(&mut doc, "ModA", true).unwrap(), "ModA");
        assert!(doc.entries[0].enabled);
        assert!(doc.entries[1].enabled);
        assert_eq!(doc.entries[0].priority, 10);
        assert_eq!(doc.entries.len(), 2);
    }

    #[test]
    fn disabling_flips_it_back() {
        let mut doc = order(vec![entry("ModA", 10, true)]);
        set_enabled(&mut doc, "moda", false).unwrap();
        assert!(!doc.entries[0].enabled);
    }

    #[test]
    fn a_package_is_found_by_directory_display_name_or_id() {
        let mut doc = order(vec![LoadOrderEntry {
            name: "Better Bodies".to_string(),
            relative_dir: "BetterBodies".to_string(),
            ..entry("x", 10, false)
        }]);
        for key in ["BetterBodies", "better bodies", "id-x"] {
            doc.entries[0].enabled = false;
            set_enabled(&mut doc, key, true).unwrap_or_else(|e| panic!("{key}: {e}"));
            assert!(doc.entries[0].enabled, "for {key}");
        }
    }

    #[test]
    fn an_unknown_name_lists_what_is_there() {
        let mut doc = order(vec![entry("ModA", 10, true)]);
        let error = set_enabled(&mut doc, "Nope", true).unwrap_err();
        assert!(error.contains("Nope"), "{error}");
        assert!(error.contains("ModA"), "{error}");
    }

    fn read(current: LoadOrder, pending: Option<LoadOrder>) -> AdminLoadOrder {
        AdminLoadOrder {
            current,
            pending,
            revision: None,
            plugin_order: Vec::new(),
            package_checksums: Default::default(),
            last_apply: None,
        }
    }

    fn changes(staged: Vec<StagedPackage>, removals: &[&str]) -> AdminPendingChanges {
        AdminPendingChanges {
            staged,
            removals: removals.iter().map(|name| name.to_string()).collect(),
            has_load_order: false,
        }
    }

    #[test]
    fn an_upload_is_enabled_at_the_end_until_somebody_says_otherwise() {
        let read = read(order(vec![entry("ModA", 10, true)]), None);
        let changes = changes(vec![staged("New Mod", &["new.esp"])], &[]);
        let mut doc = order_after_apply(&read, Some(&changes));
        assert_eq!(
            sequence(&doc),
            vec![("ModA".to_string(), 10), ("New Mod".to_string(), 20)]
        );
        assert!(doc.entries[1].enabled);
        assert!(doc.entries[1].plugins[0].enabled);
        assert_ne!(doc.entries[1].id, doc.entries[0].id);

        assert_eq!(set_enabled(&mut doc, "new mod", false).unwrap(), "New Mod");
        assert!(!doc.entries[1].enabled);
    }

    #[test]
    fn an_upload_over_a_package_keeps_its_place_and_what_was_turned_off() {
        let mut old = entry("ModA", 10, false);
        old.plugins[0].enabled = false;
        let read = read(order(vec![old, entry("ModB", 20, true)]), None);
        let changes = changes(vec![staged("moda", &["ModA.esp", "extra.esp"])], &[]);
        let doc = order_after_apply(&read, Some(&changes));
        assert_eq!(doc.entries.len(), 2);
        let replaced = &doc.entries[0];
        assert!(!replaced.enabled);
        // The host looks the package up by the spelling it is uploaded with.
        assert_eq!(replaced.relative_dir, "moda");
        let plugins: Vec<bool> = replaced.plugins.iter().map(|p| p.enabled).collect();
        assert_eq!(plugins, vec![false, true]);
    }

    #[test]
    fn what_is_removed_or_taken_back_is_not_in_an_order_sent_to_the_host() {
        // ModB is marked for removal. An upload named Gone was put in the
        // staged order, and then taken back.
        let current = order(vec![entry("ModA", 10, true), entry("ModB", 20, true)]);
        let pending = order(vec![
            entry("Gone", 10, true),
            entry("ModB", 20, true),
            entry("ModA", 30, true),
        ]);
        let doc = order_after_apply(
            &read(current, Some(pending)),
            Some(&changes(vec![], &["ModB"])),
        );
        assert_eq!(sequence(&doc), vec![("ModA".to_string(), 30)]);
    }

    fn dirs(order: &LoadOrder) -> Vec<&str> {
        let mut entries: Vec<_> = order.entries.iter().collect();
        entries.sort_by_key(|entry| entry.priority);
        entries.iter().map(|e| e.relative_dir.as_str()).collect()
    }

    #[test]
    fn a_package_moves_behind_the_one_named_wherever_that_is_by_now() {
        let mut doc = order(vec![
            entry("ModC", 30, true),
            entry("ModA", 10, true),
            entry("ModB", 20, true),
        ]);
        let edit = |package: &str, after: Option<&str>| LoadOrderEdit::MovePackage {
            package: package.to_string(),
            after: after.map(str::to_string),
        };
        edit("ModA", Some("ModC")).make(&mut doc, &[]).unwrap();
        assert_eq!(dirs(&doc), ["ModB", "ModC", "ModA"]);
        edit("ModC", None).make(&mut doc, &[]).unwrap();
        assert_eq!(dirs(&doc), ["ModC", "ModB", "ModA"]);
        assert!(edit("ModC", Some("Gone")).make(&mut doc, &[]).is_err());
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn moving_a_plugin_starts_from_the_order_the_host_worked_out() {
        // The order of the packages would load b.esp before the master it
        // needs, which the host knows and this computer does not.
        let mut doc = order(vec![
            entry("b", 10, true),
            entry("a", 20, true),
            entry("off", 30, false),
        ]);
        let host = names(&["Morrowind.esm", "a.esp", "b.esp"]);
        assert_eq!(plugin_order(&doc, &host), host);

        // A new plugin goes behind them, until the host has sorted it.
        doc.entries.push(entry("new", 40, true));
        let edit = LoadOrderEdit::MovePlugin {
            plugin: "new.esp".to_string(),
            after: Some("a.esp".to_string()),
        };
        edit.make(&mut doc, &host).unwrap();
        let expected = names(&["Morrowind.esm", "a.esp", "new.esp", "b.esp"]);
        assert_eq!(doc.content_order, Some(expected.clone()));

        // One that is turned off comes back to its place.
        doc.entries[1].enabled = false;
        assert_eq!(
            plugin_order(&doc, &host),
            names(&["Morrowind.esm", "new.esp", "b.esp"])
        );
        let back = LoadOrderEdit::MovePlugin {
            plugin: "b.esp".to_string(),
            after: Some("Morrowind.esm".to_string()),
        };
        back.make(&mut doc, &host).unwrap();
        doc.entries[1].enabled = true;
        assert_eq!(
            plugin_order(&doc, &host),
            names(&["Morrowind.esm", "b.esp", "a.esp", "new.esp"])
        );

        LoadOrderEdit::SortPluginsOnHost
            .make(&mut doc, &host)
            .unwrap();
        assert_eq!(doc.content_order, None);
    }

    #[test]
    fn without_word_from_the_host_masters_come_before_plugins() {
        let mut lua = entry("lua", 5, true);
        lua.plugins[0].file = "ui.omwscripts".to_string();
        let mut master = entry("master", 30, true);
        master.plugins[0].file = "Tamriel_Data.esm".to_string();
        master.plugins.push(PluginEntry {
            file: "Tamriel_Data.bsa".to_string(),
            enabled: true,
        });
        let mut doc = order(vec![lua, entry("a", 10, true), master]);
        doc.base_game_data = Some("/srv/morrowind".to_string());
        assert_eq!(
            plugin_order(&doc, &[]),
            names(&[
                "Morrowind.esm",
                "Tribunal.esm",
                "Bloodmoon.esm",
                "Tamriel_Data.esm",
                "a.esp",
                "ui.omwscripts"
            ])
        );
    }

    #[test]
    fn an_appended_entry_does_not_reuse_an_id_already_in_the_document() {
        let doc = order(vec![
            LoadOrderEntry {
                id: "New Mod".to_string(),
                ..entry("ModA", 10, true)
            },
            LoadOrderEntry {
                id: "New Mod-2".to_string(),
                ..entry("ModB", 20, true)
            },
        ]);
        let mut ids = EntryIds::of(&doc);
        assert_eq!(ids.fresh("New Mod"), "New Mod-3");
        assert_eq!(ids.fresh("New Mod"), "New Mod-4");
        assert_eq!(ids.fresh("Other"), "Other");
    }

    // ---- order ---------------------------------------------------------------------

    #[test]
    fn the_named_entries_move_to_the_front_in_the_order_given() {
        let mut doc = order(vec![
            entry("ModA", 10, true),
            entry("ModB", 20, true),
            entry("ModC", 30, true),
            entry("ModD", 40, true),
        ]);
        reorder(&mut doc, &["ModC".into(), "ModA".into()]).unwrap();
        assert_eq!(
            sequence(&doc),
            vec![
                ("ModC".to_string(), 10),
                ("ModA".to_string(), 20),
                ("ModB".to_string(), 30),
                ("ModD".to_string(), 40),
            ]
        );
    }

    #[test]
    fn the_unnamed_rest_keeps_its_relative_order_by_priority_not_by_position() {
        // Stored out of priority order, the way a hand-edited document can be.
        let mut doc = order(vec![
            entry("ModD", 40, true),
            entry("ModB", 20, true),
            entry("ModC", 30, true),
            entry("ModA", 10, true),
        ]);
        reorder(&mut doc, &["ModD".into()]).unwrap();
        assert_eq!(
            sequence(&doc),
            vec![
                ("ModD".to_string(), 10),
                ("ModA".to_string(), 20),
                ("ModB".to_string(), 30),
                ("ModC".to_string(), 40),
            ]
        );
    }

    #[test]
    fn naming_every_entry_is_a_full_reorder() {
        let mut doc = order(vec![entry("ModA", 10, true), entry("ModB", 20, true)]);
        reorder(&mut doc, &["ModB".into(), "ModA".into()]).unwrap();
        assert_eq!(
            sequence(&doc),
            vec![("ModB".to_string(), 10), ("ModA".to_string(), 20)]
        );
    }

    #[test]
    fn reordering_preserves_enabled_flags_and_plugins() {
        let mut doc = order(vec![entry("ModA", 10, false), entry("ModB", 20, true)]);
        reorder(&mut doc, &["ModB".into()]).unwrap();
        assert!(doc.entries[0].enabled);
        assert!(!doc.entries[1].enabled);
        assert_eq!(doc.entries[1].plugins[0].file, "ModA.esp");
    }

    #[test]
    fn an_unknown_name_in_a_reorder_is_refused_and_changes_nothing() {
        let mut doc = order(vec![entry("ModA", 10, true), entry("ModB", 20, true)]);
        let before = sequence(&doc);
        let error = reorder(&mut doc, &["ModB".into(), "Nope".into()]).unwrap_err();
        assert!(error.contains("Nope"), "{error}");
        assert_eq!(sequence(&doc), before, "a refused reorder is a no-op");
    }

    #[test]
    fn naming_the_same_entry_twice_is_refused_as_a_duplicate() {
        let mut doc = order(vec![entry("ModA", 10, true), entry("ModB", 20, true)]);
        let error = reorder(&mut doc, &["ModA".into(), "moda".into()]).unwrap_err();
        assert!(error.contains("twice"), "{error}");
    }

    #[test]
    fn reordering_an_empty_document_with_no_names_is_a_no_op() {
        let mut doc = order(vec![]);
        reorder(&mut doc, &[]).unwrap();
        assert!(doc.entries.is_empty());
    }
}
