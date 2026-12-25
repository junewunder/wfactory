use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, bail};

use super::build::Executable;
use super::in_the_workspace;
use super::pool::{Ended, Ran};

pub const LISTED_IN: &str = "xtask/test_services.toml";
pub const TOO_MANY: &str = "starts too many services";
const STARTED: &str = "     Started ";
const WITH_NO_LINE: usize = 4;
const NAMED_AS_STARTING_THE_MOST: usize = 10;
const HOW_TO_AVOID_A_REAL_SERVICE: &str = "To avoid a real service, in this order: test what a function decides by calling it; give the code a test_services::Scripted in place of the machine's job runner; rehearse a whole factory with the test-factory crate; put a test_services::StandIn first on the PATH of a program under test; let several tests look at different things in one run";

#[derive(Debug, Default)]
pub struct Numbers(pub BTreeMap<String, usize>);

impl Numbers {
    pub fn of(root: &Path) -> anyhow::Result<Numbers> {
        let text = match std::fs::read_to_string(root.join(LISTED_IN)) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error).with_context(|| format!("cannot read {LISTED_IN}")),
        };
        let numbers = toml::from_str(&text).with_context(|| {
            format!("{LISTED_IN} does not give one whole number of services for each test file")
        })?;
        Ok(Numbers(numbers))
    }

    fn number_of(&self, test: &str) -> usize {
        self.0.get(test).copied().unwrap_or(WITH_NO_LINE)
    }

    fn allows(&self, test: &str, started: usize) -> bool {
        started.saturating_mul(4) <= self.number_of(test).saturating_mul(5)
    }

    pub fn allow(&self, root: &Path, ran: &Ran<'_>) -> bool {
        ran.services
            .is_none_or(|started| self.allows(&in_the_workspace(root, ran.executable), started))
    }

    pub fn refused<'a>(
        &self,
        root: &Path,
        ran: &[Ran<'a>],
        run_alone: impl Fn(&'a Executable) -> Ran<'a>,
        say: &mut dyn FnMut(&str),
    ) -> Vec<String> {
        ran.iter()
            .filter(|ran| ran.ended == Ended::Passed && !self.allow(root, ran))
            .filter_map(|ran| {
                let test = in_the_workspace(root, ran.executable);
                self.refused_again(&test, ran.services?, &run_alone(ran.executable), say)
            })
            .collect()
    }

    fn refused_again(
        &self,
        test: &str,
        first: usize,
        again: &Ran<'_>,
        say: &mut dyn FnMut(&str),
    ) -> Option<String> {
        let counted = again.services.filter(|_| again.ended == Ended::Passed);
        let Some(alone) = counted else {
            say(&format!(
                "{test} started {first} service(s), and run again alone it did not pass or was not counted, so its first count stands:\n{}",
                super::in_full(again)
            ));
            return Some(self.told_of_a_jump(test, first, None));
        };
        if self.allows(test, alone) {
            say(&format!(
                "{test} is not refused: it started {first} service(s), more than its number allows, and {alone} when run again alone\n"
            ));
            return None;
        }
        Some(self.told_of_a_jump(test, first, Some(alone)))
    }

    fn told_of_a_jump(&self, test: &str, first: usize, alone: Option<usize>) -> String {
        let number_to_write = alone.map_or(first, |alone| alone.max(first));
        let alone = alone.map_or_else(
            || String::from("with no count from a second run alone"),
            |alone| format!("and {alone} when run again alone"),
        );
        let number = self.number_of(test);
        let whose = if self.0.contains_key(test) {
            format!("its number in {LISTED_IN} is {number}")
        } else {
            format!("a test file with no number in {LISTED_IN} gets {number}")
        };
        format!(
            "{test}: {TOO_MANY}: {first}, {alone}, and {whose}, which allows a quarter more. When several checks run at once, the services they start can keep the service manager from answering, and then all of them fail. {HOW_TO_AVOID_A_REAL_SERVICE}. If the test needs real ones, write \"{test}\" = {number_to_write} in {LISTED_IN}, sorted by path, and say why in the commit message"
        )
    }

    pub fn told(&self, root: &Path, ran: &[Ran<'_>]) -> String {
        let mut counted: Vec<(usize, String)> = ran
            .iter()
            .filter_map(|ran| Some((ran.services?, in_the_workspace(root, ran.executable))))
            .collect();
        if counted.is_empty() {
            return String::new();
        }
        counted.sort_by_key(|(started, _)| Reverse(*started));
        let total: usize = counted.iter().map(|(started, _)| started).sum();
        let mut told = format!(
            "{STARTED}{total} service(s) in the {} test file(s) that ran and were counted\n",
            counted.len()
        );
        for (started, test) in counted
            .iter()
            .filter(|(started, _)| *started > 0)
            .take(NAMED_AS_STARTING_THE_MOST)
        {
            told += &format!(
                "{STARTED}{started} service(s), its number is {}: {test}\n",
                self.number_of(test)
            );
        }
        told
    }
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let gone: Vec<String> = Numbers::of(root)?
        .0
        .into_keys()
        .filter(|test| !root.join(test).is_file())
        .map(|test| {
            format!(
                "{LISTED_IN} lists {test}, which is no file: rename its line with the file, or take the line out"
            )
        })
        .collect();
    if gone.is_empty() {
        return Ok(());
    }
    bail!("{}", gone.join("\n"))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::test_run::build::Executable;

    const LISTED: &str = "a/tests/listed.rs";

    #[test]
    fn a_file_may_start_a_quarter_more_than_its_number_and_one_with_no_number_a_few() {
        let numbers = Numbers([(LISTED.into(), 20)].into());
        for (test, started, allowed) in [
            (LISTED, 25, true),
            (LISTED, 26, false),
            ("a/tests/new.rs", 5, true),
            ("a/tests/new.rs", 6, false),
        ] {
            assert_eq!(numbers.allows(test, started), allowed, "{test} {started}");
        }
    }

    #[test]
    fn the_total_and_the_ten_files_that_start_the_most_are_told_the_most_first() {
        let executables: Vec<Executable> = (1..=12)
            .map(|number| Executable {
                path: "made_up".into(),
                source: format!("/w/a/tests/t{number}.rs").into(),
                manifest: "/w/a/Cargo.toml".into(),
                title: String::from("made up"),
                programs: Vec::new(),
            })
            .collect();
        let ran = |counted: bool| -> Vec<Ran<'_>> {
            executables
                .iter()
                .zip(1..)
                .map(|(executable, started)| Ran {
                    executable,
                    ended: Ended::Passed,
                    output: String::new(),
                    took: Duration::ZERO,
                    used: Duration::ZERO,
                    counts_its_jobs: counted,
                    services: counted.then_some(started),
                    silences: Vec::new(),
                })
                .collect()
        };
        let numbers = Numbers([(String::from("a/tests/t12.rs"), 11)].into());
        let told = numbers.told(Path::new("/w"), &ran(true));
        let lines: Vec<&str> = told.lines().collect();
        assert_eq!(lines.len(), 11, "{told}");
        assert_eq!(
            [lines[0], lines[1], lines[10]],
            [
                "     Started 78 service(s) in the 12 test file(s) that ran and were counted",
                "     Started 12 service(s), its number is 11: a/tests/t12.rs",
                "     Started 3 service(s), its number is 4: a/tests/t3.rs",
            ]
        );
        assert_eq!(numbers.told(Path::new("/w"), &ran(false)), "");
    }

    #[test]
    fn a_number_for_a_file_that_is_gone_or_that_is_no_whole_number_is_refused_before_any_build() {
        let root = tempfile::tempdir().unwrap();
        check(root.path()).unwrap();
        for folder in ["xtask", "a/tests"] {
            std::fs::create_dir_all(root.path().join(folder)).unwrap();
        }
        std::fs::write(root.path().join(LISTED), "").unwrap();
        let lists = |text: &str| {
            std::fs::write(root.path().join(LISTED_IN), text).unwrap();
            check(root.path()).map_err(|why| why.to_string())
        };
        lists(&format!("\"{LISTED}\" = 9\n")).unwrap();
        for (text, part) in [
            ("\"a/tests/gone.rs\" = 9\n", "which is no file"),
            ("\"a/tests/listed.rs\" = \"9\"\n", "whole number"),
        ] {
            let why = lists(text).unwrap_err();
            assert!(why.contains(part), "{part}: {why}");
        }
    }
}
