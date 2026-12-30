use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, bail};

use super::at_base::AtBase;
use super::build::Executable;
use super::in_the_workspace;
use super::pool::{Ended, Ran};
use super::services::Numbers;
use crate::machine_first::{
    asked, changed_since_the_default_branch, commits_this_work_started_from,
};

pub const LISTED_IN: &str = "xtask/test_budgets.toml";
const SET_IN_A_UNITS_CHECK: &str = "WF_UNIT";
const WITH_NO_LINE: Duration = Duration::from_secs(15);
const OVER_ITS_BUDGET: &str = "     Over its budget: ";
const UNDER_ITS_BUDGET: &str = "     Under half its budget: ";
const TIMES_ITS_NUMBER_ON_A_BUSY_MACHINE: u32 = 2;
const SMALLEST_PART_OF_ITS_NUMBER: u32 = 2;
const MOST_TOGETHER: &str = "most_together";
const HOW_TO_MAKE_A_TEST_CHEAP: &str = "To make a test cheap, in this order: stop the run once the test has seen what it asks about; make one run for several tests that look at different things in it; test what a function decides by calling it; compile or prepare once what is the same for every test. cargo xtask worth says which tests of a file are necessary";

#[derive(Debug)]
pub struct Budgets {
    pub with_no_line: Duration,
    pub listed: BTreeMap<String, u32>,
    pub refused_in: RefusedIn,
    pub services: Numbers,
}

#[derive(Debug)]
pub enum RefusedIn {
    NoPackage,
    PackagesOf {
        changed: BTreeSet<String>,
        added: BTreeSet<String>,
    },
}

impl RefusedIn {
    pub fn this_check(root: &Path) -> anyhow::Result<RefusedIn> {
        RefusedIn::a_check_of(is_a_units_check(), root)
    }

    fn a_check_of(a_unit: bool, root: &Path) -> anyhow::Result<RefusedIn> {
        Ok(if a_unit {
            let changed = changed_since_the_default_branch(root)?;
            let added = added_among(&changed, root)?;
            RefusedIn::PackagesOf { changed, added }
        } else {
            RefusedIn::NoPackage
        })
    }

    fn holds(&self, root: &Path, executable: &Executable) -> bool {
        let RefusedIn::PackagesOf { changed, .. } = self else {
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

    fn adds(&self, test: &str) -> bool {
        matches!(self, RefusedIn::PackagesOf { added, .. } if added.contains(test))
    }
}

pub fn is_a_units_check() -> bool {
    std::env::var_os(SET_IN_A_UNITS_CHECK).is_some()
}

fn added_among(changed: &BTreeSet<String>, root: &Path) -> anyhow::Result<BTreeSet<String>> {
    let started_from = commits_this_work_started_from(root)?;
    let mut added = BTreeSet::new();
    for path in changed.iter().filter(|path| path.ends_with(".rs")) {
        let mut was_there = started_from.is_empty();
        for commit in &started_from {
            was_there |= asked(root, &["cat-file", "-e", &format!("{commit}:{path}")])?.is_some();
        }
        if !was_there {
            added.insert(path.clone());
        }
    }
    Ok(added)
}

struct Listed {
    numbers: BTreeMap<String, u32>,
    most_together: Option<u32>,
}

impl Listed {
    fn read(text: &str) -> anyhow::Result<Listed> {
        let mut numbers: BTreeMap<String, u32> = toml::from_str(text).with_context(|| {
            format!("{LISTED_IN} does not give one whole number of seconds for each test file")
        })?;
        let most_together = numbers.remove(MOST_TOGETHER);
        Ok(Listed {
            numbers,
            most_together,
        })
    }

    fn of(root: &Path) -> anyhow::Result<Listed> {
        match std::fs::read_to_string(root.join(LISTED_IN)) {
            Ok(text) => Listed::read(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Listed::read(""),
            Err(error) => Err(error).with_context(|| format!("cannot read {LISTED_IN}")),
        }
    }

    fn adds_up_to_too_much(&self) -> Option<String> {
        let most = u64::from(self.most_together?);
        let together: u64 = self.numbers.values().copied().map(u64::from).sum();
        (together > most).then(|| {
            format!(
                "the numbers in {LISTED_IN} add up to {together}, and {MOST_TOGETHER} there allows {most}: lower them by {} together, by making those tests cheaper in this change. {HOW_TO_MAKE_A_TEST_CHEAP}",
                together - most
            )
        })
    }

    fn allows_more_than(&self, before: u32) -> Option<String> {
        if self.most_together.is_some_and(|most| most <= before) {
            return None;
        }
        let now = self
            .most_together
            .map_or_else(|| String::from("gone"), |most| most.to_string());
        Some(format!(
            "{MOST_TOGETHER} in {LISTED_IN} is {now}, and the default branch has {before}: write {MOST_TOGETHER} = {before} there again, and pay for a larger number by lowering another one. {HOW_TO_MAKE_A_TEST_CHEAP}. Only a person raises {MOST_TOGETHER}, outside a unit"
        ))
    }
}

fn most_together_before(root: &Path) -> anyhow::Result<Option<u32>> {
    let mut most = None;
    for commit in commits_this_work_started_from(root)? {
        if let Some(text) = asked(root, &["show", &format!("{commit}:{LISTED_IN}")])? {
            most = most.max(Listed::read(&text)?.most_together);
        }
    }
    Ok(most)
}

#[derive(Debug, PartialEq, Eq)]
enum Breach {
    Over(Duration),
    Under(u32),
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    check_of(is_a_units_check(), root)
}

fn check_of(a_unit: bool, root: &Path) -> anyhow::Result<()> {
    let listed = Listed::of(root)?;
    let before = if a_unit {
        most_together_before(root)?
    } else {
        None
    };
    let too_much = listed
        .adds_up_to_too_much()
        .into_iter()
        .chain(before.and_then(|before| listed.allows_more_than(before)));
    let budgets = Budgets {
        with_no_line: WITH_NO_LINE,
        listed: listed.numbers.clone(),
        refused_in: RefusedIn::NoPackage,
        services: Numbers::default(),
    };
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
        .chain(too_much)
        .collect();
    if refused.is_empty() {
        return Ok(());
    }
    bail!("{}", refused.join("\n"))
}

impl Budgets {
    pub fn of(root: &Path, refused_in: RefusedIn) -> anyhow::Result<Budgets> {
        Ok(Budgets {
            with_no_line: WITH_NO_LINE,
            listed: Listed::of(root)?.numbers,
            refused_in,
            services: Numbers::of(root)?,
        })
    }

    pub fn keep_a_pass_of(&self, root: &Path, ran: &Ran<'_>) -> bool {
        let test = in_the_workspace(root, ran.executable);
        let is_within_its_budget = !matches!(self.breach(&test, ran.used), Some(Breach::Over(_)))
            || !self.refused_in.holds(root, ran.executable);
        is_within_its_budget && self.services.allow(root, ran)
    }

    pub fn refused<'a>(
        &self,
        root: &Path,
        ran: &[Ran<'a>],
        ran_whole: impl Fn(&Executable) -> bool,
        run_alone: impl Fn(&'a Executable) -> Ran<'a>,
        at_base: impl Fn(&'a Executable) -> anyhow::Result<Option<AtBase>>,
        say: &mut dyn FnMut(&str),
    ) -> Vec<String> {
        let mut over_twice = Vec::new();
        for ran in ran.iter().filter(|ran| ran.ended == Ended::Passed) {
            let test = in_the_workspace(root, ran.executable);
            match self.breach(&test, ran.used) {
                None => {}
                Some(Breach::Under(_)) if !ran_whole(ran.executable) || !ran.counts_its_jobs => {}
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
                    let lacks_jobs = ran.counts_its_jobs && !again.counts_its_jobs;
                    let used = if again.ended == Ended::Passed && !lacks_jobs {
                        again.used
                    } else {
                        say(&format!(
                            "run again alone, it did not pass or the jobs it started were not counted, so its first reading stands:\n{}",
                            super::in_full(&again)
                        ));
                        ran.used
                    };
                    if matches!(self.breach(&test, used), Some(Breach::Over(_))) {
                        let why = self.told_of_a_cost(&test, budget, ran.used, used);
                        over_twice.push((ran.executable, test, why));
                    } else {
                        say(&format!(
                            "alone, {test} took {}, within its budget\n",
                            in_seconds(used)
                        ));
                    }
                }
            }
        }
        over_twice
            .into_iter()
            .filter_map(|(executable, test, why)| {
                self.refused_beside_its_base(&test, why, at_base(executable), say)
            })
            .collect()
    }

    pub fn most_for(&self, test: &str) -> Duration {
        let number = self.listed.get(test).copied();
        number.map_or(self.with_no_line, seconds_of) * self.times_its_number(test)
    }

    fn breach(&self, test: &str, used: Duration) -> Option<Breach> {
        let number = self.listed.get(test).copied();
        let budget = number.map_or(self.with_no_line, seconds_of);
        if used > self.most_for(test) {
            return Some(Breach::Over(budget));
        }
        number
            .filter(|_| used < budget / SMALLEST_PART_OF_ITS_NUMBER)
            .map(Breach::Under)
    }

    fn times_its_number(&self, test: &str) -> u32 {
        if self.refused_in.adds(test) && !self.listed.contains_key(test) {
            1
        } else {
            TIMES_ITS_NUMBER_ON_A_BUSY_MACHINE
        }
    }

    fn told_of_a_saving(&self, test: &str, number: u32, used: Duration) -> String {
        let fitting = number_for(used);
        let remedy = if seconds_of(fitting) <= self.with_no_line {
            self.needs_no_line()
        } else {
            format!("write \"{test}\" = {fitting} there")
        };
        format!(
            "{UNDER_ITS_BUDGET}{test}: took {} of processor time, less than half the {number}s that {LISTED_IN} lets it take. This fails no check. To keep the saving, {remedy}, and lower {MOST_TOGETHER} by as much so that no other test takes it\n",
            in_seconds(used)
        )
    }

    fn needs_no_line(&self) -> String {
        format!(
            "take its line out of {LISTED_IN}: a test file with no line may take {}",
            in_seconds(self.with_no_line)
        )
    }

    fn told_of_a_cost(
        &self,
        test: &str,
        budget: Duration,
        first: Duration,
        alone: Duration,
    ) -> String {
        let allowed = if self.times_its_number(test) == 1 {
            "a new test file with no number of its own gets no more"
        } else {
            "a busy machine may double that"
        };
        let number = number_for(alone);
        let more = number.saturating_sub(self.listed.get(test).copied().unwrap_or_default());
        format!(
            "{test}: took {} of processor time, and {} when run again alone. Its budget is {}, and {allowed}. {HOW_TO_MAKE_A_TEST_CHEAP}. A larger number has to be paid for: write \"{test}\" = {number} in {LISTED_IN} only together with other numbers there lowered by {more}, by making those tests cheaper in the same change, because all of them may add up to no more than {MOST_TOGETHER}",
            in_seconds(first),
            in_seconds(alone),
            in_seconds(budget),
        )
    }

    fn refused_beside_its_base(
        &self,
        test: &str,
        why: String,
        at_base: anyhow::Result<Option<AtBase>>,
        say: &mut dyn FnMut(&str),
    ) -> Option<String> {
        let at_base = match at_base {
            Ok(Some(at_base)) => at_base,
            Ok(None) => return Some(why),
            Err(error) => {
                say(&format!(
                    "{test} could not be compared with the commit this change starts from, so it is refused: {error:#}\n"
                ));
                return Some(why);
            }
        };
        if let Some(told) = at_base.told_if_over(test) {
            say(&told);
        }
        let allowed = self.most_for(test);
        let is_within_its_budget = at_base.with_the_change <= allowed;
        let dearer = at_base
            .why_it_excuses_nothing(allowed)
            .filter(|_| !is_within_its_budget);
        if dearer.is_none() {
            let reason = if is_within_its_budget {
                "The change keeps it within its budget"
            } else {
                "The change does not make it clearly dearer"
            };
            say(&format!(
                "{test} is not refused. {}. {reason}\n",
                at_base.told()
            ));
        }
        dearer.map(|dearer| format!("{why}. {dearer}"))
    }
}

fn seconds_of(number: u32) -> Duration {
    Duration::from_secs(number.into())
}

fn number_for(used: Duration) -> u32 {
    let whole = used.as_secs() + u64::from(used.subsec_nanos() > 0);
    u32::try_from(whole).unwrap_or(u32::MAX)
}

pub fn in_seconds(time: Duration) -> String {
    format!("{:.1}s", time.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_run::at_base::OVER_AT_THE_BASE;

    const LISTED: &str = "a/tests/listed.rs";
    const UNLISTED: &str = "a/tests/unlisted.rs";
    const NEW: &str = "a/tests/new.rs";

    fn budgets() -> Budgets {
        Budgets {
            with_no_line: WITH_NO_LINE,
            listed: BTreeMap::from([(LISTED.into(), 40)]),
            refused_in: RefusedIn::PackagesOf {
                changed: [String::from("a/src/lib.rs"), String::from(NEW)].into(),
                added: [String::from(NEW)].into(),
            },
            services: Numbers::default(),
        }
    }

    fn refused(test: &str, first: u64, alone: (Ended, u64)) -> (Vec<String>, String) {
        refused_beside(test, first, alone, || Ok(None))
    }

    fn refused_beside(
        test: &str,
        first: u64,
        alone: (Ended, u64),
        at_base: impl Fn() -> anyhow::Result<Option<AtBase>>,
    ) -> (Vec<String>, String) {
        refused_after(test, first, alone, true, at_base)
    }

    fn refused_after(
        test: &str,
        first: u64,
        alone: (Ended, u64),
        alone_counts_its_jobs: bool,
        at_base: impl Fn() -> anyhow::Result<Option<AtBase>>,
    ) -> (Vec<String>, String) {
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
            counts_its_jobs: true,
            services: None,
            silences: Vec::new(),
        };
        let mut said = String::new();
        let (alone_ended, alone_used) = alone;
        let alone_ended = std::cell::Cell::new(Some(alone_ended));
        let refused = budgets().refused(
            Path::new(""),
            &[ran(Ended::Passed, first)],
            |_| true,
            |_| Ran {
                counts_its_jobs: alone_counts_its_jobs,
                ..ran(alone_ended.take().unwrap(), alone_used)
            },
            |_| at_base(),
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
            (NEW, 15, true),
            (NEW, 20, false),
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
        for (test, budget, more) in [(UNLISTED, "15.0s", 90), (LISTED, "40.0s", 50)] {
            let (refused, _) = refused(test, 100, (Ended::Passed, 90));
            let [why] = refused.as_slice() else {
                panic!("{refused:?}")
            };
            for part in [
                test,
                "took 100.0s of processor time, and 90.0s when run again alone",
                &format!("Its budget is {budget}"),
                HOW_TO_MAKE_A_TEST_CHEAP,
                &format!(
                    "write \"{test}\" = 90 in {LISTED_IN} only together with other numbers there lowered by {more}"
                ),
            ] {
                assert!(why.contains(part), "{part}: {why}");
            }
        }
        let (once, said) = refused(UNLISTED, 100, (Ended::Passed, 14));
        assert!(once.is_empty(), "{once:?}");
        assert!(said.contains("took 14.0s, within its budget"), "{said}");
    }

    #[test]
    fn a_unit_is_refused_only_for_what_it_adds_to_a_base_that_is_over_by_itself() {
        let beside_a_base_allowed = |allowed, with_the_change, base| {
            refused_beside(LISTED, 100, (Ended::Passed, 94), || {
                Ok(Some(AtBase {
                    commit: String::from("c0"),
                    used: Duration::from_secs(base),
                    allowed: Duration::from_secs(allowed),
                    with_the_change: Duration::from_secs(with_the_change),
                }))
            })
        };
        let beside = |with_the_change, base| beside_a_base_allowed(80, with_the_change, base);
        let told_of_the_base = "over its budget at the base: a/tests/listed.rs: took 90.0s of processor time at c0, 10.0s more than the 80.0s";
        let (excused, said) = beside(91, 90);
        assert!(excused.is_empty(), "{excused:?}");
        assert!(said.contains(told_of_the_base), "{said}");

        let (dearer, said) = beside(120, 90);
        assert_eq!(dearer.len(), 1);
        assert!(dearer[0].contains("clearly dearer"), "{dearer:?}");
        assert!(said.contains(told_of_the_base), "{said}");

        let (taken_over, said) = beside(91, 70);
        assert_eq!(taken_over.len(), 1);
        assert!(
            taken_over[0].contains("it took 91.0s with this change and 70.0s at c0"),
            "{taken_over:?}"
        );
        assert!(!said.contains(OVER_AT_THE_BASE), "{said}");

        for (with_the_change, base, reason) in [
            (62, 62, "The change keeps it within its budget"),
            (81, 80, "The change does not make it clearly dearer"),
        ] {
            let (load_fell_since, said) = beside(with_the_change, base);
            assert!(load_fell_since.is_empty(), "{load_fell_since:?}");
            assert!(said.contains(reason), "{said}");
        }

        for with_the_change in [160, 161] {
            let (lowered, _) = beside_a_base_allowed(160, with_the_change, 160);
            assert_eq!(lowered.len(), 1);
            assert!(
                lowered[0].contains("lowers what a check lets it take from 160.0s to 80.0s"),
                "{lowered:?}"
            );
        }

        let (unknown, said) = refused_beside(LISTED, 100, (Ended::Passed, 90), || {
            bail!("the tests do not build")
        });
        assert_eq!(unknown.len(), 1);
        assert!(said.contains("the tests do not build"), "{said}");
    }

    #[test]
    fn the_base_is_measured_only_for_a_file_that_is_over_again_alone() {
        for (first, alone) in [(80, 80), (100, 80)] {
            let (refused, _) = refused_beside(LISTED, first, (Ended::Passed, alone), || {
                panic!("nothing is refused, so the base must not be measured")
            });
            assert!(refused.is_empty(), "{refused:?}");
        }
    }

    #[test]
    fn a_new_file_of_20_seconds_is_refused_until_it_is_cheaper_or_another_number_pays_for_it() {
        let passes = |seconds| {
            let (refused, _) = refused(NEW, seconds, (Ended::Passed, seconds));
            refused.is_empty()
        };
        assert!(!passes(20));
        assert!(passes(14), "made cheaper");

        let checkout = crate::files::tests::Checkout::on_main(&[
            (LISTED, ""),
            (
                LISTED_IN,
                &format!("\"{LISTED}\" = 40\n{MOST_TOGETHER} = 40\n"),
            ),
        ]);
        checkout.git(&["switch", "-q", "-c", "unit"]);
        let root = checkout.root();
        std::fs::write(root.join(NEW), "").unwrap();
        let lists = |numbers: &str| {
            std::fs::write(root.join(LISTED_IN), numbers).unwrap();
            check_of(true, root).map_err(|why| why.to_string())
        };
        let too_much = lists(&format!(
            "\"{LISTED}\" = 40\n\"{NEW}\" = 20\n{MOST_TOGETHER} = 40\n"
        ))
        .unwrap_err();
        for part in ["add up to 60", "lower them by 20", HOW_TO_MAKE_A_TEST_CHEAP] {
            assert!(too_much.contains(part), "{part}: {too_much}");
        }
        for raised in [format!("{MOST_TOGETHER} = 60\n"), String::new()] {
            let numbers = format!("\"{LISTED}\" = 40\n\"{NEW}\" = 20\n{raised}");
            let why = lists(&numbers).unwrap_err();
            for part in ["the default branch has 40", HOW_TO_MAKE_A_TEST_CHEAP] {
                assert!(why.contains(part), "{part}: {why}");
            }
            check_of(false, root).unwrap();
        }
        lists(&format!(
            "\"{LISTED}\" = 20\n\"{NEW}\" = 20\n{MOST_TOGETHER} = 40\n"
        ))
        .unwrap();
        let mut paid_for = budgets();
        paid_for.listed.insert(NEW.into(), 20);
        assert_eq!(paid_for.breach(NEW, Duration::from_secs(20)), None);
    }

    #[test]
    fn a_default_branch_with_no_line_for_all_together_refuses_no_number_for_it() {
        let checkout = crate::files::tests::Checkout::on_main(&[
            (LISTED, ""),
            (LISTED_IN, &format!("\"{LISTED}\" = 40\n")),
        ]);
        checkout.git(&["switch", "-q", "-c", "unit"]);
        let root = checkout.root();
        let numbers = format!("\"{LISTED}\" = 40\n{MOST_TOGETHER} = 90\n");
        std::fs::write(root.join(LISTED_IN), numbers).unwrap();
        check_of(true, root).unwrap();
    }

    #[test]
    fn a_second_run_that_crashes_early_does_not_excuse_the_first() {
        let (refused, _) = refused(UNLISTED, 100, (Ended::Crashed("signal: 9".into()), 1));
        assert_eq!(refused.len(), 1);
    }

    #[test]
    fn a_second_run_whose_jobs_are_not_counted_does_not_excuse_the_first() {
        let (refused, said) = refused_after(LISTED, 100, (Ended::Passed, 10), false, || Ok(None));
        assert_eq!(refused.len(), 1);
        assert!(said.contains("were not counted"), "{said}");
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
        let RefusedIn::PackagesOf { added, .. } = RefusedIn::a_check_of(true, root.path()).unwrap()
        else {
            panic!("a unit's check refuses in the packages it changed")
        };
        assert_eq!(
            added.iter().collect::<Vec<_>>(),
            ["committed/src/lib.rs", "uncommitted/new.rs"]
        );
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
