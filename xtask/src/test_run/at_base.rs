use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};

use super::budgets::{Budgets, RefusedIn, in_seconds};
use super::build::{self, Executable, Workspace};
use super::pool::{Ended, Ran};
use crate::files::read_git;
use crate::machine_first::commits_this_work_started_from;

pub const OVER_AT_THE_BASE: &str = "over its budget at the base: ";
pub const SET_AT_THE_BASE_OF_A_CHANGE: &str = "WF_BASE_OF";
const TREE: &str = "base-of-a-refused-file";
const SHOWN_OF_A_COMMIT: usize = 12;
const DEARER_THAN_A_BASE_OVER_ITS_BUDGET_BY_ONE_IN: u32 = 5;
const DEARER_THAN_A_BASE_WITHIN_ITS_BUDGET_BY_ONE_IN: u32 = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtBase {
    pub commit: String,
    pub used: Duration,
    pub allowed: Duration,
    pub with_the_change: Duration,
}

impl AtBase {
    fn over_by(&self) -> Option<Duration> {
        self.used
            .checked_sub(self.allowed)
            .filter(|over| !over.is_zero())
    }

    fn is_cheaper_by_more_than_one_in(&self, parts: u32) -> bool {
        self.with_the_change > self.used + self.used / parts
    }

    pub fn told_if_over(&self, test: &str) -> Option<String> {
        let over = self.over_by()?;
        Some(format!(
            "{OVER_AT_THE_BASE}{test}: took {} of processor time at {}, {} more than the {} a check lets it take\n",
            in_seconds(self.used),
            self.commit,
            in_seconds(over),
            in_seconds(self.allowed)
        ))
    }

    fn most_beside_a_lowered_budget(&self, allowed_with_the_change: Duration) -> Duration {
        self.used
            .mul_f64(allowed_with_the_change.div_duration_f64(self.allowed))
            .max(allowed_with_the_change)
    }

    pub fn why_it_excuses_nothing(&self, allowed_with_the_change: Duration) -> Option<String> {
        let why = if allowed_with_the_change < self.allowed {
            let most = self.most_beside_a_lowered_budget(allowed_with_the_change);
            (self.with_the_change > most).then(|| {
                format!(
                    "and this change lowers what a check lets it take from {} to {}, so it may take no more than {} there: make it that much cheaper, or lower its number by less",
                    in_seconds(self.allowed),
                    in_seconds(allowed_with_the_change),
                    in_seconds(most)
                )
            })
        } else if self.over_by().is_some() {
            self.is_cheaper_by_more_than_one_in(DEARER_THAN_A_BASE_OVER_ITS_BUDGET_BY_ONE_IN)
                .then(|| String::from("over its budget there too, but this change makes it clearly dearer, by more than a fifth"))
        } else {
            self.is_cheaper_by_more_than_one_in(DEARER_THAN_A_BASE_WITHIN_ITS_BUDGET_BY_ONE_IN)
                .then(|| String::from("within its budget there"))
        };
        why.map(|why| format!("{}, {why}", self.told()))
    }

    pub fn told(&self) -> String {
        format!(
            "Run at the same time, it took {} with this change and {} at {}, which this change starts from",
            in_seconds(self.with_the_change),
            in_seconds(self.used),
            self.commit
        )
    }
}

pub fn workspace_at(root: &Path, target_folder: &Path, commit: &str) -> anyhow::Result<Workspace> {
    std::fs::create_dir_all(target_folder)?;
    let tree = tempfile::tempdir_in(target_folder)?;
    check_out(root, commit, tree.path())?;
    Workspace::of(tree.path())
}

pub struct Base {
    commit: String,
    workspace: Workspace,
    budgets: Budgets,
    builds: PathBuf,
    tree: PathBuf,
    _held: File,
}

impl Drop for Base {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.tree);
    }
}

impl Base {
    pub fn of(root: &Path, target_folder: &Path) -> anyhow::Result<Base> {
        let commit = newest_commit_this_work_started_from(root)?;
        let tree = target_folder.join(TREE);
        let lock = tree.with_extension("lock");
        let held = File::create(&lock)
            .and_then(|file| file.lock().map(|()| file))
            .with_context(|| format!("cannot lock {}", lock.display()))?;
        check_out(root, &commit, &tree)?;
        let workspace = Workspace::of(&tree)?;
        Ok(Base {
            budgets: Budgets::of(&workspace.root, RefusedIn::NoPackage)?,
            commit: commit.chars().take(SHOWN_OF_A_COMMIT).collect(),
            workspace,
            builds: tree.with_extension("build"),
            tree,
            _held: held,
        })
    }

    pub fn cost_beside(
        &self,
        test: &str,
        with_the_change: &Executable,
        jobs_are_counted: bool,
        run: impl Fn(&Executable) -> Ran<'_> + Sync,
    ) -> anyhow::Result<Option<AtBase>> {
        let source = self.workspace.root.join(test);
        let mut targets = self.workspace.targets.iter();
        let Some(((package, flags), _)) = targets.find(|(_, path)| **path == source) else {
            return Ok(None);
        };
        let mut which = builds_only_in(&self.builds)?;
        which.extend([String::from(super::PACKAGE), package.clone()]);
        which.extend(flags.iter().cloned());
        let executables = build::executables(&self.workspace.root, &which)?;
        let executable = executables
            .iter()
            .find(|executable| executable.source == source)
            .with_context(|| format!("cargo built no {test} at {}", self.commit))?;
        let at_the_same_time = || {
            std::thread::scope(|scope| {
                let at_base = scope.spawn(|| run(executable));
                let changed = run(with_the_change);
                match at_base.join() {
                    Ok(at_base) => (at_base, changed),
                    Err(panicked) => std::panic::resume_unwind(panicked),
                }
            })
        };
        let lacks_jobs = |(at_base, changed): &(Ran<'_>, Ran<'_>)| {
            jobs_are_counted && !(at_base.counts_its_jobs && changed.counts_its_jobs)
        };
        let mut both = at_the_same_time();
        if lacks_jobs(&both) {
            both = at_the_same_time();
        }
        let without_all_jobs = lacks_jobs(&both);
        let (at_base, changed) = both;
        for (ran, place) in [
            (&at_base, format!("at {}", self.commit)),
            (
                &changed,
                format!("with this change while {} runs too", self.commit),
            ),
        ] {
            if ran.ended != Ended::Passed {
                bail!("it does not pass {place}:\n{}", super::in_full(ran));
            }
        }
        if without_all_jobs {
            bail!(
                "in two tries, the jobs it started were not counted both at {} and with this change, so the two cannot be compared. Run the check again:\n{}{}",
                self.commit,
                super::in_full(&at_base),
                super::in_full(&changed)
            );
        }
        Ok(Some(AtBase {
            commit: self.commit.clone(),
            used: at_base.used,
            allowed: self.budgets.most_for(test),
            with_the_change: changed.used,
        }))
    }
}

fn builds_only_in(folder: &Path) -> anyhow::Result<Vec<String>> {
    let quoted = toml::Value::try_from(folder)?;
    Ok(vec![
        String::from("--target-dir"),
        folder.display().to_string(),
        String::from("--config"),
        format!("build.build-dir={quoted}"),
    ])
}

fn newest_commit_this_work_started_from(root: &Path) -> anyhow::Result<String> {
    let started_from = commits_this_work_started_from(root)?;
    let mut args = vec!["merge-base", "--independent"];
    args.extend(started_from.iter().map(String::as_str));
    if started_from.is_empty() {
        bail!("this work shares no commit with the default branch");
    }
    let newest = String::from_utf8(read_git(root, &args)?)?;
    let first = newest.lines().next().map(String::from);
    first.context("git names no commit this work started from")
}

fn check_out(root: &Path, commit: &str, tree: &Path) -> anyhow::Result<()> {
    if tree.exists() {
        std::fs::remove_dir_all(tree)
            .with_context(|| format!("cannot remove {}", tree.display()))?;
    }
    std::fs::create_dir_all(tree)?;
    let shared = read_git(root, &git_places::absolute(&["--git-common-dir"]))?;
    let shared = String::from_utf8(shared)?;
    read_git(tree, &["init", "-q"])?;
    std::fs::write(
        tree.join(".git/objects/info/alternates"),
        format!("{}/objects\n", shared.trim_end_matches('\n')),
    )?;
    let no_hooks = "core.hooksPath=/dev/null";
    read_git(
        tree,
        &["-c", no_hooks, "checkout", "-q", "--detach", commit],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::files::tests::Checkout;
    use crate::test_run::Named;
    use crate::test_run::managers::Managers;
    use crate::test_run::pool::{self, Shape};

    const TEST: &str = "a/tests/costs.rs";
    const PASSES_ONLY_WITH_ITS_OWN_FILES_WHILE_THE_CHANGE_RUNS: &str = r#"
#[test]
fn reads() {
    assert_eq!(std::fs::read_to_string("word.txt").unwrap(), "base");
    std::fs::write("../../base-runs", "").unwrap();
    for _ in 0..1000 {
        if std::fs::exists("../../change-runs").unwrap() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the change did not run at the same time");
}
"#;
    const PASSES_WHILE_THE_BASE_RUNS: &str = "#!/bin/sh
touch ../target/change-runs
for _ in $(seq 1000); do
  [ -e ../target/base-runs ] && exit 0
  sleep 0.01
done
exit 1
";

    const CALLS_WHAT_ONLY_THE_UNIT_HAS: &str = "#[test]\nfn calls() { a::added() }\n";

    fn checkout() -> Checkout {
        let checkout = Checkout::on_main(&[
            (
                "Cargo.toml",
                "[workspace]\nresolver = \"3\"\nmembers = [\"a\"]\n",
            ),
            (
                "Cargo.lock",
                "version = 4\n\n[[package]]\nname = \"a\"\nversion = \"0.1.0\"\n",
            ),
            (
                "a/Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            ),
            (".gitignore", "target\n"),
            ("a/src/lib.rs", ""),
            (TEST, PASSES_ONLY_WITH_ITS_OWN_FILES_WHILE_THE_CHANGE_RUNS),
            ("a/word.txt", "base"),
            (
                "xtask/test_budgets.toml",
                &format!("\"{TEST}\" = 40\nmost_together = 40\n"),
            ),
        ]);
        checkout.git(&["switch", "-q", "-c", "unit"]);
        checkout.put("a/word.txt", "unit");
        checkout.put("xtask/test_budgets.toml", "most_together = 40\n");
        checkout.commit();
        checkout.put("a/tests/new.rs", "#[test]\nfn new() {}\n");
        checkout
    }

    fn with_the_change(checkout: &Checkout, name: &str, script: &str) -> Executable {
        let path = checkout.root().join("target").join(name);
        os::write_program(&path, script).unwrap();
        Executable {
            path,
            source: checkout.root().join(TEST),
            manifest: checkout.root().join("a/Cargo.toml"),
            title: String::from(name),
            programs: Vec::new(),
        }
    }

    #[test]
    fn a_file_is_measured_as_its_base_has_it_and_the_unit_builds_its_own_while_the_base_is_there() {
        let checkout = checkout();
        checkout.put("a/src/lib.rs", "pub fn added() {}\n");
        checkout.put(TEST, CALLS_WHAT_ONLY_THE_UNIT_HAS);
        let target_folder = checkout.root().join("target");
        std::fs::create_dir_all(&target_folder).unwrap();
        let base = Base::of(checkout.root(), &target_folder).unwrap();
        let managers = Managers::none(String::from("this test needs none"));
        let shape = Shape::of(2);
        let changed = with_the_change(&checkout, "passes", PASSES_WHILE_THE_BASE_RUNS);
        let beside = |test, changed| {
            base.cost_beside(test, changed, false, |one| {
                pool::run(one, &shape, &managers, &[])
            })
        };
        let cost = |test| beside(test, &changed);
        let measured = cost(TEST).unwrap().unwrap();
        assert_eq!(measured.allowed, Duration::from_secs(80));
        assert!(measured.used < measured.allowed);
        assert_eq!(cost("a/tests/new.rs").unwrap(), None);
        let base_fails = base.cost_beside(TEST, &changed, false, |one| {
            pool::run(one, &shape, &managers, &["--no-such-flag"])
        });
        let why = base_fails.unwrap_err().to_string();
        assert!(why.contains("does not pass at"), "{why}");
        let fails = with_the_change(&checkout, "fails", "#!/bin/sh\nexit 1\n");
        let why = beside(TEST, &fails).unwrap_err().to_string();
        assert!(why.contains("does not pass with this change"), "{why}");
        let tree = base.tree.clone();
        assert!(tree.exists());
        assert!(
            !tree.join("target").exists() && !target_folder.join("debug").exists(),
            "the base is built only in {}, whatever folder cargo is told to use",
            base.builds.display()
        );
        let words = ["-p", "a", "--test", "costs"].map(String::from);
        let of_the_unit = build::executables(checkout.root(), &words).unwrap();
        assert_eq!(of_the_unit[0].tests_listed(&[]).unwrap(), ["calls"]);
        assert!(
            tree.exists(),
            "a check that was stopped leaves the base there"
        );
        drop(base);
        assert!(!tree.exists());
    }

    #[test]
    fn readings_that_lack_the_jobs_of_either_run_are_taken_once_more_and_never_compared() {
        let checkout = checkout();
        let target_folder = checkout.root().join("target");
        std::fs::create_dir_all(&target_folder).unwrap();
        let base = Base::of(checkout.root(), &target_folder).unwrap();
        let changed = with_the_change(&checkout, "changed", "");
        let cost = |not_counted_at_base: &[usize], not_counted_with_the_change: &[usize]| {
            let runs = [AtomicUsize::new(0), AtomicUsize::new(0)];
            base.cost_beside(TEST, &changed, true, |one| {
                let (runs, not_counted, all) = if one.path == changed.path {
                    (&runs[1], not_counted_with_the_change, 100)
                } else {
                    (&runs[0], not_counted_at_base, 60)
                };
                let counted = !not_counted.contains(&runs.fetch_add(1, Ordering::Relaxed));
                Ran {
                    executable: one,
                    ended: Ended::Passed,
                    output: String::from(if counted { "" } else { "no manager started\n" }),
                    took: Duration::ZERO,
                    used: Duration::from_secs(if counted { all } else { 10 }),
                    counts_its_jobs: counted,
                    services: None,
                    silences: Vec::new(),
                }
            })
        };
        for (at_base, with_the_change) in [(&[][..], &[0][..]), (&[0], &[]), (&[0], &[0])] {
            let measured = cost(at_base, with_the_change).unwrap().unwrap();
            assert_eq!(
                [measured.used, measured.with_the_change],
                [60, 100].map(Duration::from_secs)
            );
        }
        for (at_base, with_the_change) in [
            (&[][..], &[0, 1][..]),
            (&[0, 1], &[]),
            (&[0, 1], &[0, 1]),
            (&[0], &[1]),
        ] {
            let why = cost(at_base, with_the_change).unwrap_err().to_string();
            for part in ["cannot be compared", "no manager started"] {
                assert!(why.contains(part), "{part}: {why}");
            }
        }
    }

    fn costing(milliseconds: u32) -> String {
        format!(
            "#[test]\nfn costs() {{ let used = || std::fs::read_to_string(\"/proc/thread-self/schedstat\").unwrap().split(' ').next().unwrap().parse::<u64>().unwrap(); while used() < {milliseconds}_000_000 {{ for n in 0..100_000 {{ std::hint::black_box(n); }} }} }}\n"
        )
    }

    fn checked_as_a_unit(checkout: &Checkout) -> (Result<(), String>, String) {
        let refused_in = || {
            Ok(RefusedIn::PackagesOf {
                changed: [String::from(TEST)].into(),
                added: std::collections::BTreeSet::new(),
            })
        };
        let words = ["-p", "a", "--test", "costs"].map(String::from);
        let mut said = String::new();
        let judged = crate::test_run::run_targets_in(
            checkout.root(),
            &Named::on_no_base(&words),
            2,
            refused_in,
            jiff::Timestamp::UNIX_EPOCH,
            || Managers::none(String::from("this test needs none")),
            &mut |text| said.push_str(text),
        );
        (judged.map_err(|why| format!("{why:#}")), said)
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "its made-up test reads its processor time from /proc"
    )]
    fn a_unit_passes_a_file_its_base_has_over_the_budget_until_it_makes_the_file_dearer() {
        let checkout = checkout();
        checkout.git(&["switch", "-q", "-C", "main"]);
        checkout.put(TEST, &costing(150));
        checkout.put("xtask/test_budgets.toml", &format!("\"{TEST}\" = 0\n"));
        checkout.commit();
        checkout.git(&["switch", "-q", "-C", "unit"]);
        checkout.put("a/src/lib.rs", "pub fn added() {}\n");
        checkout.put(TEST, &costing(50));
        let told = format!("\n{OVER_AT_THE_BASE}{TEST}: took ");

        let (judged, said) = checked_as_a_unit(&checkout);
        assert_eq!(judged, Ok(()), "{said}");
        assert!(said.contains(&told), "{said}");

        let dearer = costing(300) + CALLS_WHAT_ONLY_THE_UNIT_HAS;
        checkout.put(TEST, &dearer);
        let (judged, said) = checked_as_a_unit(&checkout);
        let why = judged.unwrap_err();
        assert!(why.contains("clearly dearer"), "{why}");
        assert!(said.contains(&told), "{said}");
    }

    #[test]
    fn a_base_excuses_what_is_not_clearly_dearer_when_both_run_at_the_same_time() {
        let at_base = |used, with_the_change| AtBase {
            commit: String::from("c0"),
            used: Duration::from_secs(used),
            allowed: Duration::from_secs(80),
            with_the_change: Duration::from_secs(with_the_change),
        };
        for (base, unit, refused_as) in [
            (100, 90, None),
            (100, 120, None),
            (100, 121, Some("clearly dearer")),
            (81, 82, None),
            (80, 81, None),
            (80, 84, None),
            (80, 85, Some("within its budget there")),
            (62, 94, Some("within its budget there")),
        ] {
            let why = at_base(base, unit).why_it_excuses_nothing(Duration::from_secs(80));
            assert_eq!(
                why.is_some(),
                refused_as.is_some(),
                "{base} {unit}: {why:?}"
            );
            assert!(
                why.unwrap_or_default()
                    .contains(refused_as.unwrap_or_default()),
                "{base} {unit}"
            );
        }
        for (base, unit, allowed, is_refused) in [
            (80, 81, 40, true),
            (80, 80, 40, true),
            (80, 41, 40, true),
            (62, 62, 40, true),
            (100, 90, 40, true),
            (100, 51, 40, true),
            (100, 50, 40, false),
            (100, 120, 100, false),
            (80, 101, 100, true),
        ] {
            let why = at_base(base, unit).why_it_excuses_nothing(Duration::from_secs(allowed));
            assert_eq!(
                why.is_some(),
                is_refused,
                "{base} {unit} {allowed}: {why:?}"
            );
            assert_eq!(
                why.unwrap_or_default()
                    .contains("lowers what a check lets it take from 80.0s to 40.0s"),
                is_refused && allowed == 40,
                "{base} {unit} {allowed}"
            );
        }
        for (base, most) in [(62, "40.0s"), (100, "50.0s")] {
            let why = at_base(base, 81).why_it_excuses_nothing(Duration::from_secs(40));
            let told = format!("it may take no more than {most} there");
            assert!(why.unwrap().contains(&told), "{base}");
        }
        assert_eq!(at_base(80, 90).told_if_over(TEST), None);
        assert_eq!(
            at_base(136, 90).told_if_over(TEST).unwrap(),
            format!(
                "{OVER_AT_THE_BASE}{TEST}: took 136.0s of processor time at c0, 56.0s more than the 80.0s a check lets it take\n"
            )
        );
    }
}
