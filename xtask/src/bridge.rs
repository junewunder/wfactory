use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::bail;
use jiff::Timestamp;

use crate::quick_pass::said_by;
use crate::test_run::build::Workspace;
use crate::test_run::passes::Passes;
use crate::test_run::pool::{LONGER_THAN_ANY_TEST_PROGRAM, ended_within, written_to};
use crate::test_run::{PASSED_BEFORE, in_words, keys, now, set_apart_from_the_list};

const TEST: &str = "tools/wf-t3/test_bridge.py";
const READS: [&str; 2] = ["tools/wf-t3", "docs/overseer.md"];
const PASSES: &str = "xtask-bridge-passes.json";

pub fn test_what_changed(root: &Path) -> anyhow::Result<()> {
    let passed_before = Bridge::of(root)?.tested_unless_it_passed()?;
    if let Some(at) = passed_before {
        println!("{PASSED_BEFORE}{}: {TEST}", in_words(at));
    }
    Ok(())
}

pub fn test_again(root: &Path) -> anyhow::Result<()> {
    Bridge::of(root)?.tested()
}

struct Bridge {
    root: PathBuf,
    python: PathBuf,
    limit: Duration,
    passes: PathBuf,
    now: Timestamp,
}

impl Bridge {
    fn of(root: &Path) -> anyhow::Result<Bridge> {
        Ok(Bridge {
            root: root.to_path_buf(),
            python: PathBuf::from("python3"),
            limit: LONGER_THAN_ANY_TEST_PROGRAM,
            passes: Workspace::of(root)?.target_folder.join(PASSES),
            now: now(),
        })
    }

    fn key(&self) -> anyhow::Result<String> {
        let python = said_by(&self.root, Command::new(&self.python).arg("--version"))?;
        keys::of_files(&self.root, TEST, &python, &READS)
    }

    fn tested_unless_it_passed(&self) -> anyhow::Result<Option<Timestamp>> {
        let passed_at = self.key().ok().and_then(|key| {
            Passes::kept_as(self.passes.clone()).still_counts(TEST, &key, self.now)
        });
        if passed_at.is_none() {
            self.tested()?;
        }
        Ok(passed_at)
    }

    fn tested(&self) -> anyhow::Result<()> {
        let before = self.key().ok();
        let ran = self.run();
        let mut passes = Passes::kept_as(self.passes.clone());
        if ran.is_err() {
            passes.remove_all_of(TEST);
        } else if let Some(key) = before
            && self.key().is_ok_and(|after| after == key)
        {
            passes.add(TEST.to_owned(), key, self.now);
        }
        if let Err(error) = passes.write(self.now) {
            println!("how {TEST} ended could not be kept, so the next check runs it: {error}");
        }
        ran
    }

    fn run(&self) -> anyhow::Result<()> {
        let printed = tempfile::tempfile()?;
        let bridge = crate::start(
            Command::new(&self.python)
                .arg(TEST)
                .current_dir(&self.root)
                .stdout(printed.try_clone()?)
                .stderr(printed.try_clone()?),
            "install python3",
        )?;
        let (used, past_its_limit) = ended_within(bridge, self.limit)?;
        if used.status.success() {
            return Ok(());
        }
        let printed = set_apart_from_the_list(&written_to(&printed)?);
        if past_its_limit {
            bail!(
                "{TEST} had not ended after {:?}, so the check ended it: the trace it printed before that shows where it waited, so give that wait an end that says what it waited for\n{printed}",
                self.limit
            );
        }
        bail!(
            "{TEST} failed with the assertion below: run python3 {TEST} to see it again\n{printed}"
        )
    }
}

#[cfg(test)]
mod tests {
    use std::process::ExitCode;

    use anyhow::Context;

    use super::*;
    use crate::{CouldNotStart, error_exit};

    const NOON: Timestamp = Timestamp::constant(1_000_000_000, 0);
    const COUNTS_ITS_RUNS: &str = "echo ran >> ../starts";

    fn with_python(script: &str) -> (tempfile::TempDir, Bridge) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("checkout");
        for file in [TEST, "tools/wf-t3/bridge.py", "docs/overseer.md", "other"] {
            let file = root.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "first\n").unwrap();
        }
        crate::files::tests::git(&root, &["init", "-q"]).unwrap();
        let python = dir.path().join("python3");
        write_python(&python, "3.1", script);
        let bridge = Bridge {
            root,
            python,
            limit: LONGER_THAN_ANY_TEST_PROGRAM,
            passes: dir.path().join(PASSES),
            now: NOON,
        };
        (dir, bridge)
    }

    fn write_python(path: &Path, version: &str, script: &str) {
        os::write_program(
            path,
            format!(
                "#!/bin/sh\n[ \"$1\" = --version ] && {{ echo {version}; exit 0; }}\n{script}\n"
            ),
        )
        .unwrap();
    }

    impl Bridge {
        fn starts(&self) -> usize {
            std::fs::read_to_string(self.root.join("../starts"))
                .unwrap_or_default()
                .lines()
                .count()
        }
    }

    #[test]
    fn a_pass_counts_for_six_hours_until_a_file_the_test_reads_or_python_changes() {
        let (_dir, mut bridge) = with_python(COUNTS_ITS_RUNS);
        assert_eq!(bridge.tested_unless_it_passed().unwrap(), None);
        assert_eq!(bridge.tested_unless_it_passed().unwrap(), Some(NOON));
        std::fs::write(bridge.root.join("other"), "second\n").unwrap();
        assert_eq!(bridge.tested_unless_it_passed().unwrap(), Some(NOON));
        assert_eq!(bridge.starts(), 1);
        bridge.tested().unwrap();
        assert_eq!(bridge.starts(), 2, "--every-test runs what passed before");

        for file in [TEST, "tools/wf-t3/bridge.py", "docs/overseer.md"] {
            std::fs::write(bridge.root.join(file), "second\n").unwrap();
            assert_eq!(bridge.tested_unless_it_passed().unwrap(), None, "{file}");
            assert_eq!(bridge.tested_unless_it_passed().unwrap(), Some(NOON));
        }
        write_python(&bridge.python, "3.2", COUNTS_ITS_RUNS);
        assert_eq!(bridge.tested_unless_it_passed().unwrap(), None);
        bridge.now += jiff::SignedDuration::from_hours(6);
        assert_eq!(bridge.tested_unless_it_passed().unwrap(), None);
    }

    #[test]
    fn a_failure_or_a_change_during_the_run_leaves_no_pass() {
        let (_dir, bridge) = with_python("[ ! -e ../fails ]");
        let fails = bridge.root.join("../fails");
        bridge.tested().unwrap();
        std::fs::write(&fails, "").unwrap();
        bridge.tested().unwrap_err();
        std::fs::remove_file(&fails).unwrap();
        assert_eq!(bridge.tested_unless_it_passed().unwrap(), None);

        let (_dir, bridge) = with_python("echo more >> docs/overseer.md");
        for _ in 0..2 {
            assert_eq!(bridge.tested_unless_it_passed().unwrap(), None);
        }
    }

    #[test]
    fn the_files_whose_change_runs_the_test_again_are_in_this_checkout() {
        let root = crate::workspace_root().unwrap();
        for read in READS.iter().chain([&TEST]) {
            assert!(
                root.join(read).exists(),
                "{read} has moved: name in READS every file {TEST} reads, or a change to it would not run the test"
            );
        }
    }

    #[test]
    fn missing_python_gives_no_verdict_but_a_failed_bridge_does() -> anyhow::Result<()> {
        let (_dir, bridge) =
            with_python("echo 'cannot run python3' >&2\necho 'failed test: quoted'\nexit 1");
        let failed = bridge.tested().unwrap_err();
        assert_eq!(
            error_exit(&failed),
            ExitCode::FAILURE,
            "a started interpreter can report a failed test"
        );
        let said = failed.to_string();
        assert!(
            said.contains("\ncannot run python3\n    failed test: quoted\n"),
            "what it printed is told, and no line of it stands for a listed Rust test: {said}"
        );
        assert_eq!(
            error_exit(&failed.context("cannot run python3")),
            ExitCode::FAILURE,
            "classify errors by type even when the diagnostic says cannot run"
        );

        std::fs::remove_file(&bridge.python)?;
        let missing = bridge
            .tested_unless_it_passed()
            .err()
            .context("a missing interpreter must not pass")?;
        assert!(
            missing.is::<CouldNotStart>(),
            "classify a missing interpreter at spawn"
        );
        assert_eq!(error_exit(&missing), ExitCode::from(75));
        assert!(missing.to_string().contains("install python3"));
        Ok(())
    }

    #[test]
    fn a_bridge_test_that_never_ends_is_ended_and_named_with_its_trace() {
        let (_dir, mut bridge) = with_python("echo 'at line 5'\nwhile :; do sleep 0.1; done");
        bridge.limit = Duration::from_secs(2);
        let error = bridge.tested().unwrap_err();
        assert_eq!(error_exit(&error), ExitCode::FAILURE);
        let said = error.to_string();
        assert!(
            said.starts_with("tools/wf-t3/test_bridge.py had not ended after 2s"),
            "{said}"
        );
        assert!(
            said.contains("\nat line 5\n"),
            "the trace python printed is told with the limit it passed: {said}"
        );
    }
}
