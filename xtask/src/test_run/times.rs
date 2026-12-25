use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::build::Executable;
use super::pool::{Ended, Ran};

const FILE: &str = "xtask-test-times.json";
const LONGER_THAN_THEIR_SOURCE: [&str; 3] = [
    "crates/lane/tests/crash_sweep.rs",
    "crates/lane/tests/pull_request_fix_crash.rs",
    "crates/lane/tests/pull_request_merge_crash.rs",
];

pub struct Times {
    root: PathBuf,
    folder: PathBuf,
    millis: BTreeMap<String, u64>,
}

impl Times {
    pub fn of_the_last_run(root: &Path, folder: &Path) -> Times {
        let millis = std::fs::read(folder.join(FILE))
            .ok()
            .and_then(|kept| serde_json::from_slice(&kept).ok())
            .unwrap_or_default();
        Times {
            root: root.to_path_buf(),
            folder: folder.to_path_buf(),
            millis,
        }
    }

    pub fn longest_first<'a>(&self, executables: &'a [Executable]) -> Vec<&'a Executable> {
        let mut ordered: Vec<&Executable> = executables.iter().collect();
        ordered.sort_by_cached_key(|executable| {
            let name = self.name_of(executable);
            let last_took = self.millis.get(&name).copied();
            let source_length =
                std::fs::metadata(&executable.source).map_or(0, |source| source.len());
            (
                last_took.is_some(),
                last_took.is_none() && !LONGER_THAN_THEIR_SOURCE.contains(&name.as_str()),
                Reverse(last_took.unwrap_or(source_length)),
                executable.path.clone(),
            )
        });
        ordered
    }

    pub fn keep(mut self, ran: &[Ran<'_>], not_run: &[Executable]) -> std::io::Result<()> {
        let mut millis: BTreeMap<String, u64> = not_run
            .iter()
            .map(|executable| self.name_of(executable))
            .filter_map(|name| Some((name.clone(), *self.millis.get(&name)?)))
            .collect();
        for ran in ran {
            let name = self.name_of(ran.executable);
            let took = match ran.ended {
                Ended::Passed | Ended::Failed(_) => Some(in_millis(ran.took)),
                Ended::Crashed(_) | Ended::PastItsLimit(_) => self.millis.remove(&name),
            };
            millis.extend(took.map(|took| (name, took)));
        }
        let written = tempfile::NamedTempFile::new_in(&self.folder)?;
        serde_json::to_writer(&written, &millis)?;
        written.persist(self.folder.join(FILE))?;
        Ok(())
    }

    fn name_of(&self, executable: &Executable) -> String {
        super::in_the_workspace(&self.root, executable)
    }
}

fn in_millis(took: Duration) -> u64 {
    u64::try_from(took.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder {
        root: tempfile::TempDir,
        executables: Vec<Executable>,
    }

    impl Folder {
        fn with_sources(lengths: &[(&str, usize)]) -> Folder {
            let root = tempfile::tempdir().unwrap();
            let executables = lengths
                .iter()
                .map(|(name, length)| {
                    let source = root.path().join(format!("{name}.rs"));
                    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
                    std::fs::write(&source, "x".repeat(*length)).unwrap();
                    Executable {
                        path: root.path().join(name),
                        source,
                        manifest: root.path().join("Cargo.toml"),
                        title: name.to_string(),
                        programs: Vec::new(),
                    }
                })
                .collect();
            Folder { root, executables }
        }

        fn times(&self) -> Times {
            Times::of_the_last_run(self.root.path(), self.root.path())
        }

        fn ran(&self, ended: impl Fn(&str) -> (Ended, u64)) {
            let ran: Vec<Ran<'_>> = self
                .executables
                .iter()
                .map(|executable| {
                    let (ended, seconds) = ended(&executable.title);
                    Ran {
                        executable,
                        ended,
                        output: String::new(),
                        took: Duration::from_secs(seconds),
                        used: Duration::ZERO,
                        counts_its_jobs: true,
                        services: None,
                        silences: Vec::new(),
                    }
                })
                .collect();
            self.times().keep(&ran, &[]).unwrap();
        }

        fn order(&self) -> Vec<&str> {
            self.times()
                .longest_first(&self.executables)
                .into_iter()
                .map(|executable| executable.title.as_str())
                .collect()
        }
    }

    fn passed_after(name: &str) -> (Ended, u64) {
        (Ended::Passed, if name == "sweeps" { 40 } else { 2 })
    }

    #[test]
    fn with_no_times_known_the_longest_source_starts_first() {
        let folder = Folder::with_sources(&[("sweeps", 1), ("long", 9), ("middle", 5)]);
        assert_eq!(folder.order(), ["long", "middle", "sweeps"]);
        std::fs::write(folder.root.path().join(FILE), "{\"long.rs\":").unwrap();
        assert_eq!(
            folder.order(),
            ["long", "middle", "sweeps"],
            "times cut short are as good as none, and must not stop a gate"
        );
    }

    #[test]
    fn in_a_new_folder_the_crash_sweeps_start_first_though_their_sources_are_short() {
        let sweep = LONGER_THAN_THEIR_SOURCE[1].strip_suffix(".rs").unwrap();
        let folder = Folder::with_sources(&[("long", 9), (sweep, 1)]);
        assert_eq!(folder.order(), [sweep, "long"]);
        folder.ran(|name| (Ended::Passed, if name == "long" { 40 } else { 2 }));
        assert_eq!(
            folder.order(),
            ["long", sweep],
            "a time says more than the list does"
        );
        let root = crate::workspace_root().unwrap();
        for source in LONGER_THAN_THEIR_SOURCE {
            assert!(
                root.join(source).is_file(),
                "{source} is gone: name in LONGER_THAN_THEIR_SOURCE the file that now holds its sweeps, or take it out"
            );
        }
    }

    #[test]
    fn what_took_longest_last_time_starts_first_however_short_its_source() {
        let folder = Folder::with_sources(&[("long", 9), ("sweeps", 1)]);
        folder.ran(passed_after);
        assert_eq!(folder.order(), ["sweeps", "long"]);
    }

    #[test]
    fn what_was_never_timed_starts_before_what_was_because_it_may_run_longest() {
        let mut folder = Folder::with_sources(&[("long", 9), ("sweeps", 1)]);
        folder.ran(passed_after);
        for (name, length) in [("new", 1), ("new_and_long", 3)] {
            let source = folder.root.path().join(format!("{name}.rs"));
            std::fs::write(&source, "x".repeat(length)).unwrap();
            folder.executables.push(Executable {
                path: folder.root.path().join(name),
                source,
                title: name.to_string(),
                ..folder.executables[0].clone()
            });
        }
        assert_eq!(folder.order(), ["new_and_long", "new", "sweeps", "long"]);
    }

    #[test]
    fn a_crash_keeps_the_time_of_the_run_before_it() {
        let folder = Folder::with_sources(&[("long", 9), ("sweeps", 1)]);
        folder.ran(passed_after);
        folder.ran(|name| match name {
            "sweeps" => (Ended::Crashed(String::from("signal: 9")), 0),
            _ => (Ended::Failed(vec![String::from("a")]), 3),
        });
        assert_eq!(
            folder.order(),
            ["sweeps", "long"],
            "a crash cuts a run short, so its time says nothing about the next"
        );
    }
}
