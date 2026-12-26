use std::io::ErrorKind;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use harness_file::{HarnessFile, Runs};

pub(super) use harness_file::FILE;

use super::{Built, Factory};
use crate::cli::{FactoryCli, FactoryCommand, Global, McpArgs, SetupAsked};
use crate::own_harness::{PrivateEntries, ServedBy, in_the_file, is_the_same_name, named_in_both};

const PLAIN_WF: &str = "wf";

pub(super) enum Loaded {
    Whole(OfTheFile),
    Refused(String),
}

pub(super) struct OfTheFile {
    file: PathBuf,
    checks: Range<usize>,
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
        let top = crate::logging::toplevel_by_files_or_git()?;
        Factory::of_the_file_in(&top)
            .or_else(|| crate::own_harness::file_here().map(|_| Factory::plain_wf()))
    }

    fn plain_wf() -> Factory {
        Factory {
            built: Built::NotHere,
            ..Factory::new(PLAIN_WF)
        }
    }

    fn of_the_file_in(top: &Path) -> Option<Factory> {
        top.join(FILE).symlink_metadata().ok()?;
        Some(Factory::plain_wf().with_the_file_of(top))
    }

    pub(super) fn with_this_persons_private_file(self) -> Factory {
        match crate::own_harness::file_here() {
            Some(file) => self
                .without_a_file_that_does_not_fit()
                .with_the_private_file(&file),
            None => self,
        }
    }

    fn with_the_private_file(self, file: &Path) -> Factory {
        let read = std::fs::read_to_string(file)
            .map_err(|error| format!("cannot read {}: {error}", file.display()))
            .and_then(|text| {
                HarnessFile::parse(&text).map_err(|mistakes| in_the_file(file, &mistakes))
            })
            .and_then(|read| takes_no_word_of_wfs(read, file))
            .and_then(|read| self.names_nothing_twice(&read, file).map(|()| read));
        let read = match read {
            Ok(read) => read,
            Err(why) => return self.refusing_the_private_file(why),
        };
        let fitted = self.fits_with_its_files().is_ok();
        let (mut factory, of_the_file) = self.with_the_checks_and_jobs_of(read, file);
        if fitted && let Err(why) = factory.fits_with_its_files() {
            factory.owner_checks.drain(of_the_file.checks);
            factory.owner_jobs.drain(of_the_file.jobs);
            return factory.refusing_the_private_file(format!(
                "the checks of {} do not fit those of this repository: {why}",
                file.display()
            ));
        }
        Factory {
            private_file: Some(Loaded::Whole(of_the_file)),
            ..factory
        }
    }

    fn refusing_the_private_file(self, why: String) -> Factory {
        Factory {
            private_file: Some(Loaded::Refused(why)),
            ..self
        }
    }

    fn names_nothing_twice(&self, read: &HarnessFile, private: &Path) -> Result<(), String> {
        let place_of = |at: usize, of: fn(&OfTheFile) -> &Range<usize>| match &self.harness_file {
            Some(Loaded::Whole(shared)) if of(shared).contains(&at) => {
                shared.file.display().to_string()
            }
            _ => format!("the code of the factory {}", self.name),
        };
        let checks = read.checks.iter().filter_map(|check| {
            let mut known = self.owner_checks.iter();
            let at = known.position(|known| is_the_same_name(&known.run.name, &check.name))?;
            let place = place_of(at, |shared| &shared.checks);
            Some(named_in_both("check", &check.name, &place, private))
        });
        let jobs = read.jobs.iter().filter_map(|job| {
            let mut known = self.owner_jobs.iter();
            let at = known.position(|known| is_the_same_name(&known.name, &job.name))?;
            let place = place_of(at, |shared| &shared.jobs);
            Some(named_in_both("job", &job.name, &place, private))
        });
        let twice: Vec<String> = checks.chain(jobs).collect();
        if twice.is_empty() {
            Ok(())
        } else {
            Err(twice.join("\n"))
        }
    }

    pub(super) fn private_entries(&self) -> Option<PrivateEntries> {
        let Some(Loaded::Whole(private)) = &self.private_file else {
            return None;
        };
        let checks = self.owner_checks.get(private.checks.clone())?.iter();
        let jobs = self.owner_jobs.get(private.jobs.clone())?.iter();
        Some(PrivateEntries::of(
            &private.file,
            &checks
                .map(|check| check.run.name.clone())
                .collect::<Vec<_>>(),
            &jobs.map(|job| job.name.clone()).collect::<Vec<_>>(),
        ))
    }

    pub(super) fn setup(&self, asked: &SetupAsked, global: &Global) -> anyhow::Result<ExitCode> {
        if asked.share
            && let Some(Loaded::Refused(why)) = &self.private_file
        {
            anyhow::bail!("nothing was moved: {why}");
        }
        let served_by = if self.is_plain_wf() {
            ServedBy::PlainWf
        } else {
            ServedBy::AFactory {
                name: self.name.clone(),
                reads_the_file: self.harness_file.is_some(),
            }
        };
        crate::own_harness::setup(asked, global, &served_by)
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
        match read.and_then(|read| takes_no_word_of_wfs(read, &file)) {
            Ok(read) => {
                let (factory, of_the_file) = self.with_the_checks_and_jobs_of(read, &file);
                Factory {
                    harness_file: Some(Loaded::Whole(of_the_file)),
                    ..factory
                }
            }
            Err(refused) => self.refusing_the_file(refused),
        }
    }

    fn refusing_the_file(self, why: String) -> Factory {
        Factory {
            harness_file: Some(Loaded::Refused(why)),
            ..self
        }
    }

    fn with_the_checks_and_jobs_of(self, read: HarnessFile, file: &Path) -> (Factory, OfTheFile) {
        let (first_check, first_job) = (self.owner_checks.len(), self.owner_jobs.len());
        let with_checks = read.checks.into_iter().fold(self, |factory, check| {
            let command = command_with_its_env(&check.runs);
            factory.owner_check(lane::RunCheck {
                name: check.name,
                command,
                time_limit: check.runs.time_limit,
                memory_max: check.runs.memory_max,
                memory_needed: None,
                slots: check.runs.slots,
                keyed: None,
                red_at_base: None,
                must_run_tests: lane::MustRunTests::OnATarget,
            })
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
        let of_the_file = OfTheFile {
            file: file.to_owned(),
            checks: first_check..with_both.owner_checks.len(),
            jobs: first_job..with_both.owner_jobs.len(),
        };
        (with_both, of_the_file)
    }

    fn fits_with_its_files(&self) -> Result<(), String> {
        self.refused_owner_checks()
            .and_then(|()| self.refused_checks_by_eye())
    }

    pub(super) fn refused_file(&self) -> Result<(), String> {
        let files = [&self.harness_file, &self.private_file];
        let refused = files.into_iter().filter_map(|file| match file {
            Some(Loaded::Refused(why)) => Some(why.as_str()),
            Some(Loaded::Whole(_)) | None => None,
        });
        let refused: Vec<&str> = refused.collect();
        if refused.is_empty() {
            Ok(())
        } else {
            Err(refused.join("\n"))
        }
    }

    pub(super) fn without_a_file_that_does_not_fit(mut self) -> Factory {
        let Some(Loaded::Whole(of_the_file)) = &self.harness_file else {
            return self;
        };
        let Err(why) = self.fits_with_its_files() else {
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
        let whose = match &self.harness_file {
            Some(Loaded::Refused(_)) => "this repository's",
            _ => "this person's private",
        };
        Some(format!(
            "The checks and jobs of {whose} {FILE} are left out of its harness, {}, because the file cannot be used. The rest of the harness, its guards included, works without the file. Mend it to have them back.\n{why}",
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
                "{name} needs a program that works units, and a {FILE} holds only checks and jobs: a Rust crate is needed for it, with a factory that can keep this file through Factory::reads_wf_toml"
            ),
            _ => Ok(()),
        }
    }
}

fn takes_no_word_of_wfs(read: HarnessFile, file: &Path) -> Result<HarnessFile, String> {
    let mut checks = read.checks.iter();
    match checks.find(|check| check.name == lane::ALL_NEEDED) {
        Some(taken) => Err(format!(
            "{1}: check.{0}: {0:?} is the word that has run_check run every check a change calls for; rename the check",
            taken.name,
            file.display()
        )),
        None => Ok(read),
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
        assert!(twice.contains("two of the owner's checks"), "{twice}");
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
