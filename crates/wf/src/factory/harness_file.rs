use std::io::ErrorKind;
use std::ops::Range;
use std::path::Path;

use harness_file::{HarnessFile, Runs};

pub(super) use harness_file::FILE;

use super::{Built, Factory};
use crate::cli::{FactoryCli, FactoryCommand, McpArgs, WriteCrateAsked};
use crate::declared_names::ReadFromFiles;
use crate::output::Output;

const PLAIN_WF: &str = "wf";

pub(super) enum Loaded {
    Whole(OfTheFile),
    Refused(String),
}

pub(super) struct OfTheFile {
    checks: Range<usize>,
    lines_of_checks: Vec<usize>,
    jobs: Range<usize>,
}

impl Factory {
    pub fn reads_wf_toml(self) -> Factory {
        match crate::logging::toplevel_by_files_or_git() {
            Some(top) => self.with_the_file_of(&top),
            None => self.refusing_the_file(format!(
                "this factory reads the {FILE} at the top of the checkout it runs in, and this directory is in none: run it inside one"
            )),
        }
    }

    pub(crate) fn of_this_checkouts_file() -> Option<Factory> {
        Factory::of_the_file_in(&crate::logging::toplevel_by_files_or_git()?)
    }

    fn of_the_file_in(top: &Path) -> Option<Factory> {
        top.join(FILE).symlink_metadata().ok()?;
        let plain = Factory {
            built: Built::NotHere,
            ..Factory::new(PLAIN_WF)
        };
        Some(plain.with_the_file_of(top))
    }

    pub(super) fn is_plain_wf(&self) -> bool {
        matches!(self.built, Built::NotHere)
    }

    fn with_the_file_of(self, top: &Path) -> Factory {
        let file = top.join(FILE);
        let read = match std::fs::read_to_string(&file) {
            Ok(text) => HarnessFile::parse(&text).map_err(|mistakes| mistakes.to_string()),
            Err(error) if error.kind() == ErrorKind::NotFound => Err(format!(
                "there is no {}, which this factory reads: write one, starting with format = {}",
                file.display(),
                harness_file::NEWEST_FORMAT
            )),
            Err(error) => Err(format!("cannot read {}: {error}", file.display())),
        };
        match read {
            Ok(read) => self.with_the_checks_and_jobs_of(read),
            Err(refused) => self.refusing_the_file(refused),
        }
    }

    fn refusing_the_file(self, why: String) -> Factory {
        Factory {
            harness_file: Some(Loaded::Refused(why)),
            ..self
        }
    }

    fn with_the_checks_and_jobs_of(self, read: HarnessFile) -> Factory {
        if let Some(taken) = read
            .checks
            .iter()
            .find(|check| check.name == lane::ALL_NEEDED)
        {
            return self.refusing_the_file(format!(
                "{FILE}: check.{0}: {0:?} is the word that has run_check run every check a change calls for; rename the check",
                taken.name
            ));
        }
        let (first_check, first_job) = (self.owner_checks.len(), self.owner_jobs.len());
        let lines_of_checks = read.checks.iter().map(|check| check.line).collect();
        let with_checks = read.checks.into_iter().fold(self, |mut factory, check| {
            let command = command_with_its_env(&check.runs);
            let check = lane::RunCheck {
                name: check.name,
                command,
                time_limit: check.runs.time_limit,
                memory_max: check.runs.memory_max,
                memory_needed: None,
                slots: check.runs.slots,
                keyed: None,
                red_at_base: None,
                must_run_tests: lane::MustRunTests::OnATarget,
            };
            factory.owner_checks.push(check.into());
            factory
        });
        let with_both = read.jobs.into_iter().fold(with_checks, |factory, job| {
            let command = command_with_its_env(&job.runs);
            factory.owner_job(lane::Run {
                name: job.name,
                command,
                time_limit: job.runs.time_limit,
                memory_max: job.runs.memory_max,
                memory_needed: None,
                slots: job.runs.slots,
            })
        });
        Factory {
            harness_file: Some(Loaded::Whole(OfTheFile {
                checks: first_check..with_both.owner_checks.len(),
                lines_of_checks,
                jobs: first_job..with_both.owner_jobs.len(),
            })),
            ..with_both
        }
    }

    pub(super) fn read_from_files(&self) -> ReadFromFiles {
        let (checks, jobs) = match &self.harness_file {
            Some(Loaded::Whole(of_the_file)) => (
                self.owner_checks.get(of_the_file.checks.clone()),
                self.owner_jobs.get(of_the_file.jobs.clone()),
            ),
            Some(Loaded::Refused(_)) | None => (None, None),
        };
        let checks = checks.unwrap_or_default().iter();
        let jobs = jobs.unwrap_or_default().iter();
        ReadFromFiles {
            script_folders: self.script_folders.clone(),
            reads_a_harness_file: self.harness_file.is_some(),
            checks: checks.map(|check| check.run.name.clone()).collect(),
            jobs: jobs.map(|job| job.name.clone()).collect(),
        }
    }

    pub(super) fn places_that_name_the_check(&self, name: &str) -> Vec<String> {
        let of_the_file = match &self.harness_file {
            Some(Loaded::Whole(of_the_file)) => Some(of_the_file),
            Some(Loaded::Refused(_)) | None => None,
        };
        let in_the_file = of_the_file.into_iter().flat_map(|of_the_file| {
            let checks = self.owner_checks.get(of_the_file.checks.clone());
            checks
                .unwrap_or_default()
                .iter()
                .zip(&of_the_file.lines_of_checks)
                .filter(|(check, _)| check.run.name == name)
                .map(|(_, line)| format!("{FILE}:{line}"))
        });
        let in_rust = self.checks_named_in_rust.iter();
        let in_rust = in_rust
            .filter(|(named, _)| named == name)
            .map(|(_, at)| format!("{}:{}", at.file(), at.line()));
        in_the_file.chain(in_rust).collect()
    }

    pub(super) fn write_crate(&self, asked: &WriteCrateAsked, out: Output) -> anyhow::Result<()> {
        if !self.is_plain_wf() {
            anyhow::bail!(
                "{} is a factory in a Rust crate already: call .reads_wf_toml() in it to have the checks and jobs of a {FILE}",
                self.name
            );
        }
        self.refused_file().map_err(anyhow::Error::msg)?;
        out.show(&crate::install::write_crate_for_the_file(asked)?)
    }

    pub(super) fn refused_file(&self) -> Result<(), String> {
        match &self.harness_file {
            Some(Loaded::Refused(why)) => Err(why.clone()),
            Some(Loaded::Whole(_)) | None => Ok(()),
        }
    }

    pub(super) fn without_a_file_that_does_not_fit(mut self) -> Factory {
        let Some(Loaded::Whole(of_the_file)) = &self.harness_file else {
            return self;
        };
        let fits = self
            .refused_owner_checks()
            .and_then(|()| self.refused_checks_by_eye());
        let Err(why) = fits else {
            return self;
        };
        let (checks, jobs) = (of_the_file.checks.clone(), of_the_file.jobs.clone());
        self.owner_checks.drain(checks);
        self.owner_jobs.drain(jobs);
        self.refusing_the_file(format!(
            "the checks of {FILE} do not fit those of the factory: {why}"
        ))
    }

    pub(super) fn tells_a_session_of_the_file(&self) -> Option<String> {
        let why = self.refused_file().err()?;
        Some(format!(
            "The checks and jobs of this repository's {FILE} are left out of its harness, {}, because the file cannot be used. The rest of the harness, its guards included, works without the file. Mend it to have them back.\n{why}",
            self.name
        ))
    }

    pub(super) fn refuse_what_needs_the_file(&self, cli: &FactoryCli) -> anyhow::Result<()> {
        let lists_every_factory = cli.machine.as_deref() == Some("");
        if goes_on_without_the_file(&cli.command) || lists_every_factory {
            return Ok(());
        }
        self.refused_file().map_err(anyhow::Error::msg)
    }

    pub(super) fn refuse_what_needs_a_crate(&self, command: &FactoryCommand) -> anyhow::Result<()> {
        match command.works_units_as() {
            Some(name) if self.is_plain_wf() => anyhow::bail!(
                "{name} needs a program that works units, and a {FILE} holds only checks and jobs: a Rust crate is needed for it, and `wf write-crate NAME` writes one that keeps this file"
            ),
            _ => Ok(()),
        }
    }
}

fn goes_on_without_the_file(command: &FactoryCommand) -> bool {
    match command {
        FactoryCommand::Mcp(args) => serves_a_session_wf_started(args),
        FactoryCommand::Wf(_)
        | FactoryCommand::Hook(_)
        | FactoryCommand::GitHook(_)
        | FactoryCommand::Guards(_)
        | FactoryCommand::Down(_)
        | FactoryCommand::CopyCalls { .. }
        | FactoryCommand::SubmitReview(_)
        | FactoryCommand::FetchBranch
        | FactoryCommand::NewTestsInACopy { .. }
        | FactoryCommand::BuildItself
        | FactoryCommand::StandIn(_)
        | FactoryCommand::AnswersForItsRun(_) => true,
        _ => false,
    }
}

fn serves_a_session_wf_started(args: &McpArgs) -> bool {
    !args.install && (args.unit.is_some() || args.review.is_some())
}

fn command_with_its_env(runs: &Runs) -> Vec<String> {
    let command = runs.command.words();
    if runs.env.is_empty() {
        return command;
    }
    let set = runs
        .env
        .iter()
        .map(|(name, value)| format!("{name}={value}"));
    std::iter::once(String::from("env"))
        .chain(set)
        .chain(command)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{FILE, Factory};

    const ONE_CHECK: &str = "format = 1\n\n[check.lint]\ncommand = \"true\"\ntime = \"1m\"\n";

    fn holding(file: &str) -> tempfile::TempDir {
        let top = tempfile::tempdir().unwrap();
        std::fs::write(top.path().join(FILE), file).unwrap();
        top
    }

    fn check_names(factory: &Factory) -> Vec<&str> {
        let checks = factory.owner_checks.iter();
        checks.map(|check| check.run.name.as_str()).collect()
    }

    fn lint_of_its_own() -> lane::RunCheck {
        lane::RunCheck {
            name: String::from("lint"),
            command: vec![String::from("true")],
            time_limit: jiff::SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: None,
            must_run_tests: lane::MustRunTests::OnATarget,
        }
    }

    fn by_eye(name: &str) -> lane::CheckByEye {
        let look = lane::WhatToLookAt {
            do_this: String::from("Open the page."),
            should_see: String::from("The title is centred."),
        };
        lane::CheckByEye::new(name, look, ["pages/**"]).unwrap()
    }

    fn refused(factory: Factory) -> String {
        factory.rehearsed().err().unwrap_or_default()
    }

    #[test]
    fn a_rust_factory_adds_to_what_the_file_names_and_a_name_given_twice_is_refused() {
        let top = holding(ONE_CHECK);
        let loaded = || Factory::new("x").with_the_file_of(top.path());
        let more = loaded().owner_check(lane::RunCheck {
            name: String::from("tests"),
            ..lint_of_its_own()
        });
        assert_eq!(check_names(&more), ["lint", "tests"]);
        assert_eq!(refused(more), "");
        let twice = refused(loaded().owner_check(lint_of_its_own()));
        let named_at = "two of the owner's checks are named \"lint\", at wf.toml:3 and ";
        assert!(twice.contains(named_at), "{twice}");
        let in_rust = twice.split_once(named_at).unwrap().1;
        assert!(in_rust.contains("harness_file.rs:"), "{twice}");
        let clashes = loaded().owner_check(lint_of_its_own()).checked().unwrap();
        assert_eq!(check_names(&clashes), ["lint"]);
        assert!(clashes.refused_file().is_err());
        let twice_in_rust = Factory::new("x")
            .owner_check(lint_of_its_own())
            .owner_check(lint_of_its_own())
            .with_the_file_of(top.path());
        assert!(twice_in_rust.checked().is_err());
        let no_crate = loaded().install().unwrap_err().to_string();
        assert!(no_crate.contains("add .built_from("), "{no_crate}");
    }

    #[test]
    fn a_check_by_eye_with_the_name_of_a_check_of_the_file_is_refused_with_both_places() {
        let top = holding(ONE_CHECK);
        let loaded = || Factory::new("x").with_the_file_of(top.path());
        assert_eq!(refused(loaded().check_by_eye(by_eye("look"))), "");
        let line = line!() + 1;
        let clashes = || loaded().check_by_eye(by_eye("lint"));
        let both = format!("at wf.toml:3 and {}:{line}: rename one", file!());
        let twice = refused(clashes());
        assert!(twice.contains(&both), "{twice}");
        let without_the_file = clashes().checked().unwrap();
        assert!(check_names(&without_the_file).is_empty());
        let why = without_the_file.refused_file().unwrap_err();
        assert!(why.contains(&both), "{why}");
    }

    #[test]
    fn a_file_that_is_missing_or_takes_a_word_of_wfs_is_refused_with_its_fix() {
        let empty = tempfile::tempdir().unwrap();
        let without = refused(Factory::new("x").with_the_file_of(empty.path()));
        assert!(
            without.contains("write one, starting with format = 1"),
            "{without}"
        );
        assert!(Factory::of_the_file_in(empty.path()).is_none());
        let top = holding(&ONE_CHECK.replace("lint", lane::ALL_NEEDED));
        let taken = refused(Factory::new("x").with_the_file_of(top.path()));
        assert!(taken.contains("rename the check"), "{taken}");
    }

    #[test]
    fn a_program_that_was_not_built_here_is_never_behind_the_checkout_and_asks_for_no_entry() {
        let top = holding(ONE_CHECK);
        let plain = Factory::of_the_file_in(top.path()).unwrap();
        let no_crate = plain.install().unwrap_err().to_string();
        assert!(no_crate.contains("not built here"), "{no_crate}");
        assert!(plain.mcp_json_drift(Some(top.path())).is_none());
        assert!(plain.codex_drift(Some(Path::new("/"))).is_none());
    }
}
