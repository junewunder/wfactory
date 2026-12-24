use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, bail};

use super::build::Executable;
use super::in_the_workspace;
use super::pool::{Ended, Ran};
use crate::machine_first::changed_since_the_default_branch;

pub const LISTED_IN: &str = "xtask/test_budgets.toml";
const SET_IN_A_UNITS_CHECK: &str = "WF_UNIT";
const WITH_NO_LINE: Duration = Duration::from_secs(15);
const OVER_ITS_BUDGET: &str = "     Over its budget: ";
const UNDER_ITS_BUDGET: &str = "     Under half its budget: ";
const TIMES_ITS_NUMBER_ON_A_BUSY_MACHINE: u32 = 2;
const SMALLEST_PART_OF_ITS_NUMBER: u32 = 2;

#[derive(Debug)]
pub struct Budgets {
    pub with_no_line: Duration,
    pub listed: BTreeMap<String, u32>,
    pub refused_in: RefusedIn,
}

#[derive(Debug)]
pub enum RefusedIn {
    NoPackage,
    PackagesOf(BTreeSet<String>),
}

impl RefusedIn {
    pub fn this_check(root: &Path) -> anyhow::Result<RefusedIn> {
        RefusedIn::a_check_of(std::env::var_os(SET_IN_A_UNITS_CHECK).is_some(), root)
    }

    fn a_check_of(a_unit: bool, root: &Path) -> anyhow::Result<RefusedIn> {
        Ok(if a_unit {
            RefusedIn::PackagesOf(changed_since_the_default_branch(root)?)
        } else {
            RefusedIn::NoPackage
        })
    }

    fn holds(&self, root: &Path, executable: &Executable) -> bool {
        let RefusedIn::PackagesOf(changed) = self else {
            return false;
        };
        let Some(package) = executable.manifest.parent() else {
            return false;
        };
        let package = package.strip_prefix(root).unwrap_or(package);
        changed
            .iter()
            .any(|path| path != LISTED_IN && Path::new(path).starts_with(package))
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Breach {
    Over(Duration),
    Under(u32),
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let budgets = Budgets::of(root, RefusedIn::NoPackage)?;
    let refused: Vec<String> = budgets
        .listed
        .iter()
        .filter_map(|(test, seconds)| {
            if !root.join(test).is_file() {
                Some(format!(
                    "{LISTED_IN} lists {test}, which is no file: rename its line with the file, or take the line out"
                ))
            } else if seconds_of(*seconds) <= budgets.with_no_line {
                Some(format!("{test} = {seconds}: {}", budgets.needs_no_line()))
            } else {
                None
            }
        })
        .collect();
    if refused.is_empty() {
        return Ok(());
    }
    bail!("{}", refused.join("\n"))
}

impl Budgets {
    pub fn of(root: &Path, refused_in: RefusedIn) -> anyhow::Result<Budgets> {
        let listed = match std::fs::read_to_string(root.join(LISTED_IN)) {
            Ok(text) => toml::from_str(&text).with_context(|| {
                format!("{LISTED_IN} does not give one whole number of seconds for each test file")
            })?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {LISTED_IN}"));
            }
        };
        Ok(Budgets {
            with_no_line: WITH_NO_LINE,
            listed,
            refused_in,
        })
    }

    pub fn keep_a_pass_of(&self, root: &Path, ran: &Ran<'_>) -> bool {
        let test = in_the_workspace(root, ran.executable);
        !matches!(self.breach(&test, ran.used), Some(Breach::Over(_)))
            || !self.refused_in.holds(root, ran.executable)
    }

    pub fn refused<'a>(
        &self,
        root: &Path,
        ran: &[Ran<'a>],
        run_alone: impl Fn(&'a Executable) -> Ran<'a>,
        say: &mut dyn FnMut(&str),
    ) -> Vec<String> {
        let mut refused = Vec::new();
        for ran in ran.iter().filter(|ran| ran.ended == Ended::Passed) {
            let test = in_the_workspace(root, ran.executable);
            match self.breach(&test, ran.used) {
                None => {}
                Some(Breach::Under(number)) => {
                    say(&self.told_of_a_saving(&test, number, ran.used));
                }
                Some(Breach::Over(budget)) if !self.refused_in.holds(root, ran.executable) => {
                    say(&format!(
                        "{OVER_ITS_BUDGET}{test}: took {} of processor time, and its budget is {}. This fails no check: only a unit that changes its package is refused over it\n",
                        in_seconds(ran.used),
                        in_seconds(budget)
                    ));
                }
                Some(Breach::Over(budget)) => {
                    say(&format!(
                        "{test} took {} of processor time, over its budget, so it runs once more alone\n",
                        in_seconds(ran.used)
                    ));
                    let again = run_alone(ran.executable);
                    let used = if again.ended == Ended::Passed {
                        again.used
                    } else {
                        say(&format!(
                            "run again alone, it did not pass, so its first reading stands:\n{}",
                            super::in_full(&again)
                        ));
                        ran.used
                    };
                    if matches!(self.breach(&test, used), Some(Breach::Over(_))) {
                        refused.push(told_of_a_cost(&test, budget, ran.used, used));
                    } else {
                        say(&format!(
                            "alone, {test} took {}, within its budget\n",
                            in_seconds(used)
                        ));
                    }
                }
            }
        }
        refused
    }

    fn breach(&self, test: &str, used: Duration) -> Option<Breach> {
        let number = self.listed.get(test).copied();
        let budget = number.map_or(self.with_no_line, seconds_of);
        if used > budget * TIMES_ITS_NUMBER_ON_A_BUSY_MACHINE {
            return Some(Breach::Over(budget));
        }
        number
            .filter(|_| used < budget / SMALLEST_PART_OF_ITS_NUMBER)
            .map(Breach::Under)
    }

    fn told_of_a_saving(&self, test: &str, number: u32, used: Duration) -> String {
        let fitting = number_for(used);
        let remedy = if seconds_of(fitting) <= self.with_no_line {
            self.needs_no_line()
        } else {
            format!("write \"{test}\" = {fitting} there")
        };
        format!(
            "{UNDER_ITS_BUDGET}{test}: took {} of processor time, less than half the {number}s that {LISTED_IN} lets it take. This fails no check. To keep the saving, {remedy}\n",
            in_seconds(used)
        )
    }

    fn needs_no_line(&self) -> String {
        format!(
            "take its line out of {LISTED_IN}: a test file with no line may take {}",
            in_seconds(self.with_no_line)
        )
    }
}

fn told_of_a_cost(test: &str, budget: Duration, first: Duration, alone: Duration) -> String {
    format!(
        "{test}: took {} of processor time, and {} when run again alone. Its budget is {}, and a busy machine may double that. Start fewer programs, test it with a plain function, or fold cases into one run. cargo xtask worth says which of its tests are necessary. If it must cost this much, write \"{test}\" = {} in {LISTED_IN} in the same commit and say why in the commit message",
        in_seconds(first),
        in_seconds(alone),
        in_seconds(budget),
        number_for(alone)
    )
}

fn seconds_of(number: u32) -> Duration {
    Duration::from_secs(number.into())
}

fn number_for(used: Duration) -> u32 {
    let whole = used.as_secs() + u64::from(used.subsec_nanos() > 0);
    u32::try_from(whole).unwrap_or(u32::MAX)
}

fn in_seconds(time: Duration) -> String {
    format!("{:.1}s", time.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTED: &str = "a/tests/listed.rs";
    const UNLISTED: &str = "a/tests/unlisted.rs";

    fn budgets() -> Budgets {
        Budgets {
            with_no_line: WITH_NO_LINE,
            listed: BTreeMap::from([(LISTED.into(), 40)]),
            refused_in: RefusedIn::PackagesOf([String::from("a/src/lib.rs")].into()),
        }
    }

    fn refused(test: &str, first: u64, alone: (Ended, u64)) -> (Vec<String>, String) {
        let executable = Executable {
            path: test.into(),
            source: test.into(),
            manifest: "a/Cargo.toml".into(),
            title: test.into(),
            programs: Vec::new(),
        };
        let ran = |ended, seconds| Ran {
            executable: &executable,
            ended,
            output: String::new(),
            took: Duration::ZERO,
            used: Duration::from_secs(seconds),
        };
        let mut said = String::new();
        let (alone_ended, alone_used) = alone;
        let alone_ended = std::cell::Cell::new(Some(alone_ended));
        let refused = budgets().refused(
            Path::new(""),
            &[ran(Ended::Passed, first)],
            |_| ran(alone_ended.take().unwrap(), alone_used),
            &mut |text| said.push_str(text),
        );
        (refused, said)
    }

    #[test]
    fn a_file_may_take_up_to_twice_its_number_and_a_listed_one_no_less_than_half() {
        for (test, seconds, within) in [
            (UNLISTED, 0, true),
            (UNLISTED, 30, true),
            (UNLISTED, 31, false),
            (LISTED, 19, false),
            (LISTED, 20, true),
            (LISTED, 80, true),
            (LISTED, 81, false),
        ] {
            let used = Duration::from_secs(seconds);
            assert_eq!(
                budgets().breach(test, used).is_none(),
                within,
                "{test} {seconds}"
            );
        }
    }

    #[test]
    fn a_file_over_its_budget_is_refused_only_when_it_is_over_again_alone() {
        for (test, budget) in [(UNLISTED, "15.0s"), (LISTED, "40.0s")] {
            let (refused, _) = refused(test, 100, (Ended::Passed, 90));
            let [why] = refused.as_slice() else {
                panic!("{refused:?}")
            };
            for part in [
                test,
                "took 100.0s of processor time, and 90.0s when run again alone",
                &format!("Its budget is {budget}"),
                "Start fewer programs, test it with a plain function, or fold cases into one run",
                "cargo xtask worth",
                &format!("write \"{test}\" = 90 in {LISTED_IN} in the same commit"),
            ] {
                assert!(why.contains(part), "{part}: {why}");
            }
        }
        let (once, said) = refused(UNLISTED, 100, (Ended::Passed, 14));
        assert!(once.is_empty(), "{once:?}");
        assert!(said.contains("took 14.0s, within its budget"), "{said}");
    }

    #[test]
    fn a_second_run_that_crashes_early_does_not_excuse_the_first() {
        let (refused, _) = refused(UNLISTED, 100, (Ended::Crashed("signal: 9".into()), 1));
        assert_eq!(refused.len(), 1);
    }

    #[test]
    fn a_saving_is_told_with_the_number_to_write_or_the_line_to_take_out() {
        for (seconds, remedy) in [
            (18, format!("write \"{LISTED}\" = 18 there")),
            (15, format!("take its line out of {LISTED_IN}")),
        ] {
            let used = Duration::from_secs(seconds);
            let told = budgets().told_of_a_saving(LISTED, 40, used);
            assert!(told.contains(&remedy), "{told}");
        }
        let (refused, said) = refused(LISTED, 5, (Ended::Crashed("not run again".into()), 5));
        assert!(refused.is_empty(), "{refused:?}");
        assert!(said.contains("took 5.0s of processor time"), "{said}");
        assert!(!said.contains("not run again"), "{said}");
    }

    #[test]
    fn a_units_check_refuses_in_the_packages_it_changed_since_the_default_branch() {
        let root = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| crate::files::tests::git(root.path(), args).unwrap();
        let commit = |path: &str| {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "changed").unwrap();
            git(&["add", "-A"]);
            git(&[
                "-c",
                "user.name=a",
                "-c",
                "user.email=a@b",
                "commit",
                "-qm",
                "a",
            ]);
        };
        git(&["init", "-q", "-b", "main"]);
        commit("landed-before/src/lib.rs");
        git(&["switch", "-q", "-c", "unit"]);
        commit("committed/src/lib.rs");
        commit(LISTED_IN);
        git(&["switch", "-q", "main"]);
        commit("landed-since/src/lib.rs");
        git(&["switch", "-q", "unit"]);
        let user = ["-c", "user.name=a", "-c", "user.email=a@b"];
        git(&[&user[..], &["merge", "-q", "--no-edit", "main"]].concat());
        std::fs::create_dir_all(root.path().join("uncommitted")).unwrap();
        std::fs::write(root.path().join("uncommitted/new.rs"), "").unwrap();

        let of_the_package = |name: &str| Executable {
            path: name.into(),
            source: name.into(),
            manifest: root.path().join(name).join("Cargo.toml"),
            title: name.into(),
            programs: Vec::new(),
        };
        let refused_by = |a_unit| {
            let refused_in = RefusedIn::a_check_of(a_unit, root.path()).unwrap();
            [
                "landed-before",
                "landed-since",
                "committed",
                "commit",
                "uncommitted",
                "xtask",
            ]
            .into_iter()
            .filter(|name| refused_in.holds(root.path(), &of_the_package(name)))
            .collect::<Vec<_>>()
        };
        assert_eq!(refused_by(true), ["committed", "uncommitted"]);
        assert!(refused_by(false).is_empty());
    }

    #[test]
    fn a_line_for_a_file_that_is_gone_or_needs_none_is_refused_before_any_build() {
        let root = tempfile::tempdir().unwrap();
        check(root.path()).unwrap();
        for folder in ["xtask", "a/tests"] {
            std::fs::create_dir_all(root.path().join(folder)).unwrap();
        }
        std::fs::write(root.path().join(LISTED), "").unwrap();
        let lists = |text: &str| {
            std::fs::write(root.path().join(LISTED_IN), text).unwrap();
            check(root.path())
        };
        lists(&format!("\"{LISTED}\" = 16\n")).unwrap();
        for (text, part) in [
            (format!("\"{LISTED}\" = 15\n"), "take its line out"),
            (format!("\"{UNLISTED}\" = 16\n"), "which is no file"),
            (format!("\"{LISTED}\" = \"16\"\n"), "whole number"),
        ] {
            let why = lists(&text).unwrap_err().to_string();
            assert!(why.contains(part), "{part}: {why}");
        }
    }
}
