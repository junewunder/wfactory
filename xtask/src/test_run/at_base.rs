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
const PARTS_OF_ITS_COST: u32 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtBase {
    pub commit: String,
    pub used: Duration,
    pub allowed: Duration,
}

impl AtBase {
    fn over_by(&self) -> Option<Duration> {
        self.used
            .checked_sub(self.allowed)
            .filter(|over| !over.is_zero())
    }

    fn is_clearly_cheaper_than(&self, used: Duration) -> bool {
        used > self.used + self.used / PARTS_OF_ITS_COST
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

    pub fn why_it_excuses_nothing(&self, used: Duration) -> Option<String> {
        let AtBase { commit, .. } = self;
        let at_base = in_seconds(self.used);
        if self.over_by().is_none() {
            Some(format!(
                "At {commit}, which this change starts from, it took {at_base}, within its budget"
            ))
        } else if self.is_clearly_cheaper_than(used) {
            Some(format!(
                "It is over its budget at {commit} too, which this change starts from, but took {at_base} there: this change makes it clearly dearer, by more than a fifth"
            ))
        } else {
            None
        }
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

    pub fn cost_of(
        &self,
        test: &str,
        run: impl FnOnce(&Executable) -> Ran<'_>,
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
        let ran = run(executable);
        if ran.ended != Ended::Passed {
            bail!(
                "it does not pass at {}:\n{}",
                self.commit,
                super::in_full(&ran)
            );
        }
        Ok(Some(AtBase {
            commit: self.commit.clone(),
            used: ran.used,
            allowed: self.budgets.most_for(test),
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
    let shared = read_git(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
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
    use super::*;
    use crate::files::tests::Checkout;
    use crate::test_run::Named;
    use crate::test_run::managers::Managers;
    use crate::test_run::pool::{self, Shape};

    const TEST: &str = "a/tests/costs.rs";
    const PASSES_ONLY_WITH_ITS_OWN_FILES: &str = "#[test]\nfn reads() { assert_eq!(std::fs::read_to_string(\"word.txt\").unwrap(), \"base\") }\n";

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
            (TEST, PASSES_ONLY_WITH_ITS_OWN_FILES),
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
        let cost = |test| base.cost_of(test, |there| pool::run(there, &shape, &managers, &[]));
        let measured = cost(TEST).unwrap().unwrap();
        assert_eq!(measured.allowed, Duration::from_secs(80));
        assert!(measured.used < measured.allowed);
        assert_eq!(cost("a/tests/new.rs").unwrap(), None);
        let failed = base.cost_of(TEST, |there| {
            pool::run(there, &shape, &managers, &["--no-such-flag"])
        });
        let why = failed.unwrap_err().to_string();
        assert!(why.contains("does not pass at"), "{why}");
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
    fn a_base_over_its_budget_excuses_what_is_not_clearly_dearer() {
        let at_base = |used| AtBase {
            commit: String::from("c0"),
            used: Duration::from_secs(used),
            allowed: Duration::from_secs(80),
        };
        for (base, unit, excused) in [
            (100, 90, true),
            (100, 120, true),
            (100, 121, false),
            (80, 81, false),
            (81, 82, true),
        ] {
            let why = at_base(base).why_it_excuses_nothing(Duration::from_secs(unit));
            assert_eq!(why.is_none(), excused, "{base} {unit}: {why:?}");
        }
        assert_eq!(at_base(80).told_if_over(TEST), None);
        assert_eq!(
            at_base(136).told_if_over(TEST).unwrap(),
            format!(
                "{OVER_AT_THE_BASE}{TEST}: took 136.0s of processor time at c0, 56.0s more than the 80.0s a check lets it take\n"
            )
        );
    }
}
