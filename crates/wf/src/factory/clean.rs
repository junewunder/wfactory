use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use os::{DiskUse, DiskWalk, Os};
use serde::Serialize;

use super::Factory;
use crate::cli::CleanArgs;
use crate::commands::open_store;
use crate::disk_usage::{Item, in_words};
use crate::output::Render;

#[derive(Debug, Serialize)]
pub(super) struct CleanShown {
    removed: bool,
    total: DiskUse,
    items: Vec<Item>,
    stays: Vec<Stay>,
}

#[derive(Debug, Serialize)]
struct Stay {
    path: String,
    why: String,
}

impl Factory {
    pub(super) fn clean(
        &self,
        os: &dyn Os,
        args: &CleanArgs,
        root: &Path,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
    ) -> anyhow::Result<CleanShown> {
        let state_dir = &std::path::absolute(state_dir)?;
        std::fs::create_dir_all(state_dir)?;
        let mut store = open_store(state_dir, clock())?;
        let mut clean = lane::Clean {
            store: &mut store,
            os,
            state_dir,
            root,
            git_limit: lane::DEFAULT_GIT_LIMIT,
            max_attempts: *self.max_attempts,
            cache: args.cache,
        };
        let found = clean.would_go(clock())?;
        let mut walk = DiskWalk::default();
        let mut items: BTreeMap<PathBuf, Item> = found
            .goes
            .into_iter()
            .map(|left| {
                let item = Item {
                    path: within(state_dir, &left.path),
                    unit: left.unit.map(|unit| unit.0),
                    name: left.name,
                    used: walk.measure(&left.path),
                };
                (left.path, item)
            })
            .collect();
        let mut stays = found.stays;
        if args.yes {
            let cleared = clean.clear_with(clock(), &self.commits())?;
            items.retain(|path, _| cleared.removed.contains(path));
            stays = cleared.stays;
        }
        Ok(CleanShown::of(
            args.yes,
            items.into_values().collect(),
            stays
                .into_iter()
                .map(|stay| Stay {
                    path: within(state_dir, &stay.path),
                    why: stay.why,
                })
                .collect(),
        ))
    }
}

fn within(state_dir: &Path, path: &Path) -> String {
    path.strip_prefix(state_dir)
        .unwrap_or(path)
        .display()
        .to_string()
}

impl CleanShown {
    fn of(removed: bool, mut items: Vec<Item>, stays: Vec<Stay>) -> CleanShown {
        items.sort_by_key(|item| std::cmp::Reverse(item.used.bytes));
        let mut total = DiskUse::default();
        for item in &items {
            total.add(&item.used);
        }
        CleanShown {
            removed,
            total,
            items,
            stays,
        }
    }
}

impl Render for CleanShown {
    fn human(&self) -> String {
        let mut text = match (self.items.is_empty(), self.removed) {
            (true, true) => String::from("removed nothing\n"),
            (true, false) => String::from("nothing to remove\n"),
            (false, true) => format!(
                "removed {} in {}:\n",
                in_words(&self.total),
                self.items.len()
            ),
            (false, false) => format!(
                "would remove {} in {}; nothing is removed without --yes:\n",
                in_words(&self.total),
                self.items.len()
            ),
        };
        for item in &self.items {
            text.push_str(&format!("  {}\n", item.line()));
        }
        if !self.stays.is_empty() {
            text.push_str("stays:\n");
        }
        for stay in &self.stays {
            text.push_str(&format!("  {}: {}\n", stay.path, stay.why));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use jiff::{SignedDuration, Timestamp};
    use os::DiskWalk;
    use test_services::Scripted;
    use tracker::Tracker;

    use super::CleanShown;
    use crate::cli::CleanArgs;
    use crate::factory::up::tests::asks_no_worker;
    use crate::output::Render;

    const NOW: Timestamp = Timestamp::UNIX_EPOCH;

    fn cleaned(dir: &Path, yes: bool) -> anyhow::Result<CleanShown> {
        let args = CleanArgs { yes, cache: false };
        let (root, state) = (dir.join("checkout"), dir.join("state"));
        asks_no_worker().clean(&Scripted::new(), &args, &root, &state, &|| NOW)
    }

    fn a_finished_units_plain_trees(dir: &Path) {
        let root = dir.join("checkout");
        std::fs::create_dir(&root).unwrap();
        let made = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(made.success());
        let state = dir.join("state");
        std::fs::create_dir(&state).unwrap();
        let mut store = crate::commands::open_store(&state, NOW).unwrap();
        let mut tracker = Tracker::new(&mut store);
        tracker.add("greet", "", "unit", NOW).unwrap();
        let claim = tracker
            .claim("lane-1", SignedDuration::from_mins(30), NOW)
            .unwrap()
            .unwrap();
        tracker
            .finish(claim.unit.id, claim.attempt, "", NOW)
            .unwrap();
        for (file, bytes) in [
            ("work/unit-1-a1/target/build", 300_000),
            ("base/unit-1-a1/built", 50_000),
            ("kept/lane-1/target/build", 700_000),
            ("keyed/lane-1/tree/source", 9_000),
        ] {
            let path = state.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, vec![7; bytes]).unwrap();
            std::fs::File::open(&path).unwrap().sync_all().unwrap();
        }
    }

    fn held_in_trees(dir: &Path) -> u64 {
        let mut walk = DiskWalk::default();
        ["work", "base", "kept", "keyed"]
            .map(|under| walk.measure(&dir.join("state").join(under)).bytes)
            .iter()
            .sum()
    }

    #[test]
    fn the_listed_total_is_what_yes_frees_and_the_list_alone_frees_nothing() {
        let dir = tempfile::tempdir().unwrap();
        a_finished_units_plain_trees(dir.path());
        let before = held_in_trees(dir.path());
        let listed = cleaned(dir.path(), false).unwrap();
        assert_eq!(held_in_trees(dir.path()), before);
        let paths: Vec<&str> = listed.items.iter().map(|item| item.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "kept/lane-1",
                "work/unit-1-a1",
                "base/unit-1-a1",
                "keyed/lane-1"
            ]
        );
        assert!(listed.total.bytes >= 1_059_000, "{listed:?}");
        let human = listed.human();
        assert!(
            human.contains("nothing is removed without --yes"),
            "{human}"
        );
        assert!(
            human.contains("unit 1 \"greet\" in work/unit-1-a1"),
            "{human}"
        );
        let removed = cleaned(dir.path(), true).unwrap();
        assert_eq!(removed.items, listed.items);
        assert_eq!(before - held_in_trees(dir.path()), listed.total.bytes);
        assert_eq!(
            cleaned(dir.path(), false).unwrap().human(),
            "nothing to remove\n"
        );
    }

    #[test]
    fn an_open_run_is_named_and_nothing_goes_with_or_without_yes() {
        let dir = tempfile::tempdir().unwrap();
        a_finished_units_plain_trees(dir.path());
        let mut store = crate::commands::open_store(&dir.path().join("state"), NOW).unwrap();
        let up = tracker::Up {
            lanes: Some(1),
            ..tracker::Up::default()
        };
        tracker::Runs::new(&mut store).up(&up, NOW).unwrap();
        let before = held_in_trees(dir.path());
        for yes in [false, true] {
            let refused = cleaned(dir.path(), yes).unwrap_err().to_string();
            assert!(refused.contains("nothing was removed"), "{refused}");
            assert!(refused.contains("run 1 is open"), "{refused}");
            assert_eq!(held_in_trees(dir.path()), before);
        }
    }
}
