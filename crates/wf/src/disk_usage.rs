use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::Context;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use jobs::bytes_in_words;
use os::{DiskUse, DiskWalk};
use serde::{Deserialize, Serialize};
use store::Store;
use tracker::Tracker;

pub const DISK_USAGE_FILE: &str = "disk-usage.json";
pub const LARGEST_KEPT: usize = 20;
pub const LARGEST_SHOWN: usize = 5;

const UNIT_TREES: [&str; 3] = [lane::WORK_DIR, lane::LANDING_DIR, lane::BASE_DIR];
const OTHER_TREES: &[&str] = &[
    lane::KEPT_DIR,
    lane::KEYED_DIR,
    lane::OWNER_COPIES_DIR,
    lane::UNIT_COPIES_DIR,
    lane::CHECK_COPIES_DIR,
    lane::TRIALS_DIR,
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(flatten)]
    pub used: DiskUse,
}

impl Item {
    pub(crate) fn line(&self) -> String {
        let what = match (self.unit, &self.name) {
            (Some(unit), Some(title)) => format!("unit {unit} {title:?} in {}", self.path),
            (_, Some(name)) => format!("{name} in {}", self.path),
            _ => self.path.clone(),
        };
        format!("{what}: {}", in_words(&self.used))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Area {
    #[serde(flatten)]
    pub used: DiskUse,
    pub count: usize,
    pub largest: Vec<Item>,
}

impl Area {
    fn measure(
        walk: &mut DiskWalk,
        state_dir: &Path,
        dirs: &[&str],
        describe: impl Fn(&str) -> (Option<i64>, Option<String>),
    ) -> Area {
        let mut area = Area::default();
        for dir in dirs {
            let (own, each) = walk.measure_each(&state_dir.join(dir));
            area.used.add(&own);
            for (name, used) in each {
                area.used.add(&used);
                let file_name = name.to_string_lossy();
                let (unit, name) = describe(&file_name);
                area.largest.push(Item {
                    path: format!("{dir}/{file_name}"),
                    unit,
                    name,
                    used,
                });
            }
        }
        area.count = area.largest.len();
        area.largest
            .sort_by_key(|item| std::cmp::Reverse(item.used.bytes));
        area
    }

    fn only_the_largest(mut self) -> Area {
        self.largest.truncate(LARGEST_KEPT);
        self
    }

    fn human(&self, text: &mut String, what: &str, shown: usize) {
        text.push_str(&format!(
            "  {what}: {} in {}\n",
            in_words(&self.used),
            self.count
        ));
        for item in self.largest.iter().take(shown) {
            text.push_str(&format!("    {}\n", item.line()));
        }
        if shown > 0 && self.count > shown {
            text.push_str(&format!("    and {} smaller\n", self.count - shown));
        }
    }
}

pub(crate) fn in_words(used: &DiskUse) -> String {
    let bytes = bytes_in_words(used.bytes);
    match &used.unread_because {
        None => bytes,
        Some(why) => format!(
            "at least {bytes} ({} could not be read, first {why})",
            used.unread
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    pub measured_at: Timestamp,
    pub total: DiskUse,
    pub work_trees: Area,
    pub other_trees: Area,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack_lander_tree: Option<Item>,
    pub cache_entries: Area,
    pub unfinished_cache_entries: Area,
    pub job_output: Area,
    #[serde(default)]
    pub scratch_folders: Area,
}

impl Reading {
    pub fn measure(store: &mut Store, now: Timestamp) -> anyhow::Result<Reading> {
        let titles: BTreeMap<i64, String> = Tracker::new(store)
            .list(None)?
            .into_iter()
            .map(|unit| (unit.id.0, unit.title))
            .collect();
        let state_dir = store.state_dir();
        let cached: BTreeMap<String, String> = cache::entries_in(store.sql()?, None)?
            .into_iter()
            .filter_map(|row| Some((row.key, row.recorded?.name)))
            .collect();
        let of_unit = |file_name: &str| {
            let unit = lane::work_tree_of(file_name).map(|(unit, _)| unit.0);
            (unit, unit.and_then(|unit| titles.get(&unit).cloned()))
        };
        let of_key = |file_name: &str| (None, cached.get(file_name).cloned());
        let unnamed = |_: &str| (None, None);
        let in_builds = |dir: &str| format!("{}/{dir}", cache::BUILDS_DIR);
        let mut walk = DiskWalk::default();
        let work_trees = Area::measure(&mut walk, state_dir, &UNIT_TREES, of_unit);
        let other_trees =
            Area::measure(&mut walk, state_dir, OTHER_TREES, unnamed).only_the_largest();
        let path = lane::STACK_LANDER_DIR.to_owned();
        let tree = state_dir.join(&path);
        let stack_lander_tree = tree.is_dir().then(|| Item {
            path,
            unit: None,
            name: None,
            used: walk.measure(&tree),
        });
        let cache_entries = Area::measure(
            &mut walk,
            state_dir,
            &[&in_builds(cache::ENTRIES_DIR)],
            of_key,
        )
        .only_the_largest();
        let unfinished_cache_entries = Area::measure(
            &mut walk,
            state_dir,
            &[
                &in_builds(cache::ASSEMBLING_DIR),
                &in_builds(cache::SCRATCH_DIR),
            ],
            of_key,
        )
        .only_the_largest();
        let job_output =
            Area::measure(&mut walk, state_dir, &[lane::JOBS_DIR], unnamed).only_the_largest();
        let scratch_folders =
            Area::measure(&mut walk, state_dir, &crate::scratch::SCRATCH_DIRS, unnamed)
                .only_the_largest();
        let mut total = DiskUse::default();
        for area in [
            &work_trees,
            &other_trees,
            &cache_entries,
            &unfinished_cache_entries,
            &job_output,
            &scratch_folders,
        ] {
            total.add(&area.used);
        }
        if let Some(tree) = &stack_lander_tree {
            total.add(&tree.used);
        }
        tracing::info!(
            name: "status.disk_measured",
            bytes = total.bytes,
            unread = total.unread,
            looked_at = walk.looked_at(),
            "status.disk_measured"
        );
        Ok(Reading {
            measured_at: now,
            total,
            work_trees,
            other_trees,
            stack_lander_tree,
            cache_entries,
            unfinished_cache_entries,
            job_output,
            scratch_folders,
        })
    }

    pub fn keep(&self, state_dir: &Path) -> anyhow::Result<()> {
        let path = state_dir.join(DISK_USAGE_FILE);
        let cannot = || format!("cannot keep the disk reading in {}", path.display());
        let partial = tempfile::NamedTempFile::new_in(state_dir).with_context(cannot)?;
        std::fs::write(partial.path(), serde_json::to_vec(self)?).with_context(cannot)?;
        partial.persist(&path).with_context(cannot)?;
        Ok(())
    }

    fn kept(state_dir: &Path) -> anyhow::Result<Option<Reading>> {
        let path = state_dir.join(DISK_USAGE_FILE);
        let cannot = || format!("cannot read {}", path.display());
        match std::fs::read(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            read => Ok(Some(
                serde_json::from_slice(&read.with_context(cannot)?).with_context(cannot)?,
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reading", rename_all = "snake_case")]
pub enum DiskUsage {
    Measured {
        age_seconds: u64,
        not_measured: Vec<String>,
        #[serde(flatten)]
        kept: Box<Reading>,
    },
    NotMeasured,
    Unknown {
        why: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reading", rename_all = "snake_case")]
pub enum TotalKept {
    Measured {
        measured_at: Timestamp,
        age_seconds: u64,
        #[serde(flatten)]
        used: DiskUse,
    },
    NotMeasured,
    Unknown {
        why: String,
    },
}

impl TotalKept {
    pub fn says(&self) -> String {
        match self {
            TotalKept::Measured {
                age_seconds, used, ..
            } => format!(
                "disk {} as measured {}",
                in_words(used),
                age_in_words(*age_seconds)
            ),
            TotalKept::NotMeasured => String::from("disk not measured yet"),
            TotalKept::Unknown { why } => format!("disk unknown ({why})"),
        }
    }
}

impl DiskUsage {
    pub fn total(&self) -> TotalKept {
        match self {
            DiskUsage::Measured {
                age_seconds, kept, ..
            } => TotalKept::Measured {
                measured_at: kept.measured_at,
                age_seconds: *age_seconds,
                used: kept.total.clone(),
            },
            DiskUsage::NotMeasured => TotalKept::NotMeasured,
            DiskUsage::Unknown { why } => TotalKept::Unknown { why: why.clone() },
        }
    }

    pub fn last(state_dir: &Path, now: Timestamp) -> DiskUsage {
        match Reading::kept(state_dir) {
            Ok(Some(reading)) => DiskUsage::of(reading, state_dir, now),
            Ok(None) => DiskUsage::NotMeasured,
            Err(why) => DiskUsage::Unknown {
                why: format!("{why:#}"),
            },
        }
    }

    pub fn measured_now(store: &mut Store, now: Timestamp) -> anyhow::Result<DiskUsage> {
        let reading = Reading::measure(store, now)?;
        if let Err(why) = reading.keep(store.state_dir()) {
            tracing::warn!(name: "status.disk_reading_not_kept", why = format!("{why:#}"), "status.disk_reading_not_kept");
        }
        Ok(DiskUsage::of(reading, store.state_dir(), now))
    }

    fn of(reading: Reading, state_dir: &Path, now: Timestamp) -> DiskUsage {
        let not_measured =
            UNIT_TREES
                .iter()
                .flat_map(|dir| {
                    let listing = std::fs::read_dir(state_dir.join(dir));
                    listing.into_iter().flatten().flatten().map(move |listed| {
                        format!("{dir}/{}", listed.file_name().to_string_lossy())
                    })
                })
                .filter(|path| {
                    !reading
                        .work_trees
                        .largest
                        .iter()
                        .any(|item| item.path == *path)
                })
                .collect::<std::collections::BTreeSet<String>>()
                .into_iter()
                .collect();
        DiskUsage::Measured {
            age_seconds: now
                .duration_since(reading.measured_at)
                .as_secs()
                .max(0)
                .unsigned_abs(),
            not_measured,
            kept: Box::new(reading),
        }
    }

    pub fn human(&self) -> String {
        let (age_seconds, not_measured, kept) = match self {
            DiskUsage::NotMeasured => {
                return String::from(
                    "disk the factory keeps: not measured yet; status --disk measures it\n",
                );
            }
            DiskUsage::Unknown { why } => {
                return format!(
                    "disk the factory keeps: unknown ({why}); status --disk measures it again\n"
                );
            }
            DiskUsage::Measured {
                age_seconds,
                not_measured,
                kept,
            } => (*age_seconds, not_measured, kept),
        };
        let mut text = format!(
            "disk the factory keeps: {}, measured {} at {}{}\n",
            in_words(&kept.total),
            age_in_words(age_seconds),
            kept.measured_at
                .to_zoned_datetime(TimeZone::system())
                .strftime("%Y-%m-%d %H:%M"),
            if age_seconds < 60 {
                ""
            } else {
                "; status --disk measures it again"
            }
        );
        kept.work_trees
            .human(&mut text, "units' work trees", LARGEST_SHOWN);
        if !not_measured.is_empty() {
            text.push_str(&format!(
                "    not measured, made since: {}\n",
                not_measured.join(", ")
            ));
        }
        kept.other_trees
            .human(&mut text, "trees kept between units", LARGEST_SHOWN);
        if let Some(tree) = &kept.stack_lander_tree {
            text.push_str(&format!("  the stack lander's trees in {}\n", tree.line()));
        }
        kept.cache_entries
            .human(&mut text, "cache entries", LARGEST_SHOWN);
        kept.unfinished_cache_entries
            .human(&mut text, "unfinished cache entries", LARGEST_SHOWN);
        kept.job_output.human(&mut text, "job output", 0);
        kept.scratch_folders
            .human(&mut text, "scratch folders", LARGEST_SHOWN);
        text
    }
}

pub(crate) fn age_in_words(seconds: u64) -> String {
    match i64::try_from(seconds / 60) {
        Ok(0) => String::from("less than a minute ago"),
        Ok(minutes) => format!("{:#} ago", SignedDuration::from_mins(minutes)),
        Err(_) => String::from("long ago"),
    }
}

#[cfg(test)]
mod tests {
    use super::{DISK_USAGE_FILE, DiskUsage, LARGEST_KEPT};
    use jiff::{SignedDuration, Timestamp};
    use store::Store;

    fn store(dir: &std::path::Path) -> Store {
        crate::commands::open_a_store_of_a_test(&dir.join("state.db"), uuid::Uuid::from_u128(1))
    }

    #[test]
    fn a_kept_reading_tells_its_age_and_the_trees_made_since_without_a_new_walk() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = store(dir.path());
        let at = Timestamp::UNIX_EPOCH;
        assert_eq!(DiskUsage::last(dir.path(), at), DiskUsage::NotMeasured);
        assert!(
            DiskUsage::NotMeasured
                .human()
                .contains("not measured yet; status --disk")
        );
        std::fs::create_dir_all(dir.path().join("work/unit-1-a1")).unwrap();
        let DiskUsage::Measured { kept: first, .. } =
            DiskUsage::measured_now(&mut store, at).unwrap()
        else {
            panic!("it was just measured");
        };
        assert_eq!(first.cache_entries.used.bytes, 0);
        assert_eq!(first.total.unread, 0);

        std::fs::create_dir_all(dir.path().join("work/unit-2-a1")).unwrap();
        std::fs::write(dir.path().join("work/unit-1-a1/new"), vec![1; 1 << 20]).unwrap();
        let later = at + SignedDuration::from_mins(125);
        let shown = DiskUsage::last(dir.path(), later);
        let DiskUsage::Measured {
            age_seconds,
            not_measured,
            kept,
        } = &shown
        else {
            panic!("{shown:?}");
        };
        assert_eq!(*age_seconds, 125 * 60);
        assert_eq!(not_measured, &["work/unit-2-a1"]);
        assert_eq!(kept, &first);
        let human = shown.human();
        assert!(human.contains("measured 2h 5m ago"), "{human}");
        assert!(
            human.contains("not measured, made since: work/unit-2-a1"),
            "{human}"
        );
    }

    #[test]
    fn a_reading_that_cannot_be_read_is_unknown_and_not_empty() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(DISK_USAGE_FILE), "{").unwrap();
        let shown = DiskUsage::last(dir.path(), Timestamp::UNIX_EPOCH);
        assert!(matches!(shown, DiskUsage::Unknown { .. }), "{shown:?}");
        assert!(shown.human().contains("unknown (cannot read"));
    }

    #[test]
    fn the_stack_landers_trees_are_listed_beside_any_number_of_larger_trees() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = store(dir.path());
        for kept in 0..=LARGEST_KEPT {
            let tree = dir.path().join(lane::KEPT_DIR).join(kept.to_string());
            std::fs::create_dir_all(&tree).unwrap();
            std::fs::write(tree.join("built"), vec![1; 1 << 16]).unwrap();
        }
        let before = DiskUsage::measured_now(&mut store, Timestamp::UNIX_EPOCH).unwrap();
        assert!(!before.human().contains("stack lander"));
        let target = dir.path().join("stack-lander/conflicts/target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("built"), vec![1; 1 << 12]).unwrap();
        let after = DiskUsage::measured_now(&mut store, Timestamp::UNIX_EPOCH).unwrap();
        assert!(
            after
                .human()
                .contains("  the stack lander's trees in stack-lander: 1 MiB\n"),
            "{}",
            after.human()
        );
        let (DiskUsage::Measured { kept: before, .. }, DiskUsage::Measured { kept: after, .. }) =
            (before, after)
        else {
            panic!("both were just measured");
        };
        let tree = after.stack_lander_tree.unwrap().used.bytes;
        assert!(tree >= 1 << 12);
        assert_eq!(after.total.bytes, before.total.bytes + tree);
    }

    #[test]
    fn the_copies_checks_run_on_are_counted_with_the_other_trees() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = store(dir.path());
        let copy = dir.path().join(lane::CHECK_COPIES_DIR).join("suite-1");
        std::fs::create_dir_all(copy.join("tree")).unwrap();
        std::fs::write(copy.join("tree/built"), vec![1; 1 << 16]).unwrap();
        let shown = DiskUsage::measured_now(&mut store, Timestamp::UNIX_EPOCH).unwrap();
        let DiskUsage::Measured { kept, .. } = shown else {
            panic!("it was just measured");
        };
        assert!(kept.other_trees.used.bytes >= 1 << 16);
        assert_eq!(kept.other_trees.largest[0].path, "check-copies/suite-1");
    }

    #[test]
    fn only_the_largest_job_outputs_are_listed_while_all_of_them_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = store(dir.path());
        let jobs = dir.path().join(lane::JOBS_DIR);
        std::fs::create_dir(&jobs).unwrap();
        for job in 0..LARGEST_KEPT + 3 {
            std::fs::write(jobs.join(format!("{job}.out")), "ran").unwrap();
        }
        let shown = DiskUsage::measured_now(&mut store, Timestamp::UNIX_EPOCH).unwrap();
        let DiskUsage::Measured { kept, .. } = shown else {
            panic!("it was just measured");
        };
        assert_eq!(kept.job_output.count, LARGEST_KEPT + 3);
        assert_eq!(kept.job_output.largest.len(), LARGEST_KEPT);
    }
}
