//! Taking back what one change did to a load order.
//!
//! Others may have changed the order since, and their changes stay. So only what the change
//! did is turned round, on the order as it is now.

use std::collections::{HashMap, HashSet};

use super::super::load_order::{plugin_order, renumber, Names};
use super::super::server::longest_rising;
use crate::instance_data::{LoadOrder, LoadOrderEntry, PluginEntry};

/// A change, as the load order before it and after it.
#[derive(Debug, Clone)]
pub struct OrderChange {
    pub before: LoadOrder,
    pub after: LoadOrder,
    /// The plugins as the game loaded them before.
    plugins_before: Vec<String>,
}

impl OrderChange {
    /// `host_order` is that of [`plugin_order`], from before the change.
    pub fn new(before: LoadOrder, after: LoadOrder, host_order: &[String]) -> Self {
        let named = before.content_order.clone();
        Self {
            plugins_before: named.unwrap_or_else(|| plugin_order(&before, host_order)),
            before,
            after,
        }
    }

    /// What the change did to all packages but these.
    pub(super) fn without(&self, packages: &Names) -> Self {
        let mut rest = self.clone();
        let mut plugins = Names::default();
        for order in [&mut rest.before, &mut rest.after] {
            order.entries.retain(|entry| {
                let stays = !packages.has(&entry.relative_dir);
                if !stays {
                    entry.plugins.iter().for_each(|plugin| {
                        plugins.add(&plugin.file);
                    });
                }
                stays
            });
        }
        let named = [&mut rest.before, &mut rest.after];
        let named = named.map(|order| order.content_order.as_mut());
        for order in named
            .into_iter()
            .flatten()
            .chain([&mut rest.plugins_before])
        {
            order.retain(|name| !plugins.has(name));
        }
        rest
    }

    /// Takes the change back in `order`. A package or plugin that is not there now stays away.
    pub fn take_back(&self, order: &mut LoadOrder) {
        let (before, after) = (by_folder(&self.before), by_folder(&self.after));
        for entry in &mut order.entries {
            let folder = key(&entry.relative_dir);
            if let Some(was) = before.get(&folder) {
                switch_back(entry, was, after.get(&folder).copied());
            }
        }

        order.entries.sort_by_key(|entry| entry.priority);
        let mut folders = folders(order);
        places_back(&mut folders, &sorted(&self.before), &sorted(&self.after));
        let places: HashMap<String, usize> = folders
            .into_iter()
            .enumerate()
            .map(|(place, folder)| (folder, place))
            .collect();
        order
            .entries
            .sort_by_key(|entry| places.get(&key(&entry.relative_dir)).copied());
        renumber(&mut order.entries);

        let (before, after) = (&self.before.content_order, &self.after.content_order);
        if before == after {
            return;
        }
        if order.content_order == *after {
            order.content_order.clone_from(before);
        } else if let (Some(after), Some(now)) = (after, &mut order.content_order) {
            places_back(now, &self.plugins_before, after);
        }
        // Otherwise somebody has left the order to the host since, or has made one after this
        // change had left it to the host.
    }
}

/// Turns the package and its plugins on or off as they were, where the change did that.
/// `became` is what the change made of the package, if it left it there.
fn switch_back(entry: &mut LoadOrderEntry, was: &LoadOrderEntry, became: Option<&LoadOrderEntry>) {
    if became.is_none_or(|became| became.enabled != was.enabled) {
        entry.enabled = was.enabled;
    }
    if became.is_none() {
        entry.name.clone_from(&was.name);
    }
    let switches = |plugins: &[PluginEntry]| -> HashMap<String, bool> {
        let switch = |plugin: &PluginEntry| (key(&plugin.file), plugin.enabled);
        plugins.iter().map(switch).collect()
    };
    let before = switches(&was.plugins);
    let after = became.map_or_else(HashMap::new, |became| switches(&became.plugins));
    for plugin in &mut entry.plugins {
        let file = key(&plugin.file);
        match before.get(&file) {
            Some(was_on) if after.get(&file) != Some(was_on) => plugin.enabled = *was_on,
            _ => {}
        }
    }
}

/// Puts the names that had to move on the way from `before` to `after` behind those that they
/// followed before. The rest of `now` keeps its order.
fn places_back(now: &mut Vec<String>, before: &[String], after: &[String]) {
    let place_before: HashMap<String, usize> = before
        .iter()
        .enumerate()
        .map(|(place, name)| (key(name), place))
        .collect();
    let places: Vec<usize> = after
        .iter()
        .filter_map(|name| place_before.get(&key(name)).copied())
        .collect();
    let stayed: HashSet<usize> = longest_rising(&places)
        .into_iter()
        .map(|index| places[index])
        .collect();

    let mut moved: HashMap<String, String> = HashMap::new();
    let mut rest = Vec::with_capacity(now.len());
    for name in now.drain(..) {
        match place_before.get(&key(&name)) {
            Some(place) if !stayed.contains(place) => {
                moved.insert(key(&name), name);
            }
            _ => rest.push(name),
        }
    }
    let there: HashSet<String> = rest.iter().map(|name| key(name)).collect();

    // What each of them followed: one that did not move, or nothing.
    let mut leader = None;
    let mut followers: HashMap<Option<String>, Vec<String>> = HashMap::new();
    for name in before.iter().map(|name| key(name)) {
        if let Some(name) = moved.remove(&name) {
            followers.entry(leader.clone()).or_default().push(name);
        } else if there.contains(&name) {
            leader = Some(name);
        }
    }
    now.extend(followers.remove(&None).unwrap_or_default());
    for name in rest {
        let leads = followers.remove(&Some(key(&name)));
        now.push(name);
        now.extend(leads.unwrap_or_default());
    }
}

/// Names are the same in any case, as for the host.
fn key(name: &str) -> String {
    name.to_ascii_lowercase()
}

fn by_folder(order: &LoadOrder) -> HashMap<String, &LoadOrderEntry> {
    let entries = order.entries.iter();
    entries
        .map(|entry| (key(&entry.relative_dir), entry))
        .collect()
}

fn folders(order: &LoadOrder) -> Vec<String> {
    let entries = order.entries.iter();
    entries.map(|entry| key(&entry.relative_dir)).collect()
}

/// The folders in the order in which the game reads them.
fn sorted(order: &LoadOrder) -> Vec<String> {
    let mut entries: Vec<&LoadOrderEntry> = order.entries.iter().collect();
    entries.sort_by_key(|entry| entry.priority);
    entries
        .iter()
        .map(|entry| key(&entry.relative_dir))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::super::load_order::LoadOrderEdit;
    use super::*;
    use crate::admin::says_the_same;
    use crate::instance_data::PackageKind;

    fn entry(name: &str) -> LoadOrderEntry {
        LoadOrderEntry {
            id: format!("id-{name}"),
            name: name.to_string(),
            kind: PackageKind::Mod,
            relative_dir: name.to_string(),
            enabled: true,
            priority: 0,
            plugins: vec![PluginEntry {
                file: format!("{name}.esp"),
                enabled: true,
            }],
            tree_checksum: None,
        }
    }

    fn order(names: &[&str]) -> LoadOrder {
        let mut order = LoadOrder {
            entries: names.iter().map(|name| entry(name)).collect(),
            ..LoadOrder::default()
        };
        renumber(&mut order.entries);
        order
    }

    fn moving(package: &str, after: Option<&str>) -> LoadOrderEdit {
        LoadOrderEdit::MovePackage {
            package: package.to_string(),
            after: after.map(str::to_string),
        }
    }

    fn turning(package: &str, enabled: bool) -> LoadOrderEdit {
        LoadOrderEdit::SetPackageEnabled {
            package: package.to_string(),
            enabled,
        }
    }

    fn moving_plugin(plugin: &str, after: Option<&str>) -> LoadOrderEdit {
        LoadOrderEdit::MovePlugin {
            plugin: plugin.to_string(),
            after: after.map(str::to_string),
        }
    }

    fn made(before: &LoadOrder, edits: &[LoadOrderEdit]) -> LoadOrder {
        let mut after = before.clone();
        for edit in edits {
            edit.make(&mut after, &[]).unwrap();
        }
        after
    }

    #[test]
    fn a_change_that_is_taken_back_leaves_the_order_as_it_was() {
        let before = order(&["A", "B", "C", "D", "E"]);
        let by_hand = made(&before, &[moving_plugin("E.esp", None)]);
        let plugin_off = LoadOrderEdit::SetPluginEnabled {
            package: "B".to_string(),
            plugin: "B.esp".to_string(),
            enabled: false,
        };
        for (before, edits) in [
            (&before, vec![turning("C", false), plugin_off]),
            (&before, vec![moving("A", Some("D"))]),
            (&before, vec![moving("E", None), moving("B", Some("D"))]),
            (
                &before,
                vec![
                    moving("A", Some("E")),
                    moving("B", Some("E")),
                    moving("D", None),
                ],
            ),
            (&before, vec![moving_plugin("A.esp", Some("C.esp"))]),
            (&by_hand, vec![moving_plugin("A.esp", Some("C.esp"))]),
            (&by_hand, vec![LoadOrderEdit::SortPluginsOnHost]),
        ] {
            let after = made(before, &edits);
            assert!(!says_the_same(before, &after), "{edits:?}");
            let (mut now, expected) = (after.clone(), before);
            OrderChange::new(before.clone(), after, &[]).take_back(&mut now);
            assert!(says_the_same(&now, expected), "{edits:?}: {now:?}");
        }
    }

    #[test]
    fn what_others_have_changed_since_stays() {
        let before = order(&["A", "B", "C", "D"]);
        let mine = made(&before, &[moving("A", Some("D")), turning("B", false)]);
        let theirs = [
            moving("D", None),
            moving_plugin("C.esp", None),
            turning("C", false),
        ];
        let mut now = made(&mine, &theirs);
        now.entries.push(LoadOrderEntry {
            priority: 90,
            ..entry("New")
        });
        OrderChange::new(before, mine, &[]).take_back(&mut now);
        assert_eq!(folders(&now), ["a", "d", "b", "c", "new"]);
        let on: Vec<bool> = now.entries.iter().map(|entry| entry.enabled).collect();
        assert_eq!(on, [true, true, true, false, true]);
        assert_eq!(now.content_order.unwrap()[0], "C.esp");
    }

    #[test]
    fn the_plugin_order_of_somebody_else_stays() {
        let sorted = ["A.esp", "B.esp", "C.esp", "D.esp"].map(str::to_string);
        let by_host = order(&["A", "B", "C", "D"]);
        let by_hand = LoadOrder {
            content_order: Some(sorted.to_vec()),
            ..by_host.clone()
        };
        let sort = || LoadOrderEdit::SortPluginsOnHost;
        for (before, mine, theirs, expected) in [
            (
                &by_host,
                moving_plugin("C.esp", None),
                moving_plugin("D.esp", None),
                Some(["D.esp", "A.esp", "B.esp", "C.esp"]),
            ),
            (&by_host, moving_plugin("C.esp", None), sort(), None),
            (&by_hand, moving_plugin("C.esp", None), sort(), None),
            (
                &by_hand,
                sort(),
                moving_plugin("D.esp", None),
                Some(["D.esp", "A.esp", "B.esp", "C.esp"]),
            ),
        ] {
            let made = |from: &LoadOrder, edit: &LoadOrderEdit| {
                let mut order = from.clone();
                edit.make(&mut order, &sorted).unwrap();
                order
            };
            let after = made(before, &mine);
            let mut now = made(&after, &theirs);
            OrderChange::new(before.clone(), after, &sorted).take_back(&mut now);
            let expected = expected.map(|names| names.map(str::to_string).to_vec());
            assert_eq!(now.content_order, expected, "{mine:?}, then {theirs:?}");
        }
    }

    #[test]
    fn a_package_that_is_left_out_stays_as_somebody_else_has_it() {
        let before = order(&["A", "B", "C"]);
        let mut after = made(
            &before,
            &[moving_plugin("C.esp", None), turning("C", false)],
        );
        after.entries.remove(0);
        // Another A, at the end, with its plugin first and turned off.
        let mut now = after.clone();
        let mut theirs = entry("A");
        (theirs.priority, theirs.plugins[0].enabled) = (90, false);
        now.entries.push(theirs);
        let names = ["A.esp", "C.esp", "B.esp"];
        now.content_order = Some(names.map(str::to_string).to_vec());
        let change = OrderChange::new(before, after, &[]);
        change.without(&Names::of(["a"])).take_back(&mut now);
        assert_eq!(folders(&now), ["b", "c", "a"]);
        assert!(now.entries[1].enabled);
        assert!(!now.entries[2].plugins[0].enabled);
        assert_eq!(now.content_order.unwrap(), ["A.esp", "B.esp", "C.esp"]);
    }

    /// It comes back as a new package, at the end and turned on.
    #[test]
    fn a_removed_package_gets_its_place_and_its_switches_back() {
        let mut before = order(&["A", "B", "C"]);
        before.entries[1].enabled = false;
        before.entries[1].plugins[0].enabled = false;
        before.entries[1].name = "Better B".to_string();
        let mut after = before.clone();
        after.entries.remove(1);
        let mut now = after.clone();
        now.entries.push(LoadOrderEntry {
            priority: 90,
            ..entry("B")
        });
        let expected = before.clone();
        OrderChange::new(before, after, &[]).take_back(&mut now);
        assert!(says_the_same(&now, &expected), "{now:?}");
    }
}
