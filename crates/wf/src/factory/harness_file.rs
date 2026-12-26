use std::io::ErrorKind;
use std::path::Path;

use harness_file::{HarnessFile, Runs};

pub(super) use harness_file::FILE;

use super::{Built, Factory};
use crate::cli::{FactoryCli, FactoryCommand};

const PLAIN_WF: &str = "wf";

pub(super) enum Loaded {
    Whole,
    Refused(String),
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
        Factory {
            harness_file: Some(Loaded::Whole),
            ..with_both
        }
    }

    pub(super) fn refused_file(&self) -> Result<(), String> {
        match &self.harness_file {
            Some(Loaded::Refused(why)) => Err(why.clone()),
            Some(Loaded::Whole) | None => Ok(()),
        }
    }

    pub(super) fn refuse_what_needs_the_file(&self, cli: &FactoryCli) -> anyhow::Result<()> {
        let lists_every_factory = cli.machine.as_deref() == Some("");
        let goes_on_without_it = matches!(
            cli.command,
            FactoryCommand::Wf(_)
                | FactoryCommand::CopyCalls { .. }
                | FactoryCommand::SubmitReview(_)
                | FactoryCommand::Down(_)
        );
        if goes_on_without_it || lists_every_factory {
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
