use std::io::ErrorKind;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use harness_file::{Command, Glob, HarnessFile, Ready, Runs, Targets, ToldBy};
use lane::{ListedTargets, OperatorCheck, Readiness, Remedy, TargetsOf, shell_join};

pub(super) use harness_file::FILE;

use super::file_guards::{GivesGuides, GuardsOfAFile};
use super::{Built, Factory};
use crate::cli::{FactoryCli, FactoryCommand, Global, McpArgs, SetupAsked, TRUST, WriteCrateAsked};
use crate::declared_names::ReadFromFiles;
use crate::file_trust::{FileTrust, Stands, WhyHeldBack, command_in_words};
use crate::mcp::TakesATarget;
use crate::output::Output;
use crate::own_harness::{
    PrivateEntries, ServedBy, in_the_file, is_the_same_name, named_in_both, tools_in_both,
};
use crate::script_tools::{LeftOut, Sources, ToolsOfAFile};
use crate::status::GlobOfNoFile;

const PLAIN_WF: &str = "wf";
const HOW_IT_IS_ACCEPTED: &str = "A person has to look at what the file holds and accept it, by running this in a terminal of their own";

pub(super) enum Loaded {
    Whole(Box<OfTheFile>),
    Refused(String),
    HeldBack(Box<HeldBack>),
}

pub(super) struct HeldBack {
    top: PathBuf,
    file: HarnessFile,
    why: WhyHeldBack,
}

pub(super) struct ReferencesInFile<'a> {
    pub path: &'a Path,
    pub references: &'a harness_file::References,
    pub globs: &'a [Glob],
    pub mistakes: &'a [harness_file::Mistake],
}

pub(super) struct OfTheFile {
    file: PathBuf,
    checks: Range<usize>,
    lines_of_checks: Vec<usize>,
    jobs: Range<usize>,
    globs: Vec<Glob>,
    references: harness_file::References,
    job_targets: Range<usize>,
    tools: ToolsOfAFile,
    guards: GuardsOfAFile,
}

impl HeldBack {
    pub(super) fn names_check(&self, name: &str) -> bool {
        self.file.checks.iter().any(|check| check.name == name)
    }

    pub(super) fn names_job(&self, name: &str) -> bool {
        self.file.jobs.iter().any(|job| job.name == name)
    }

    pub(super) fn what(&self) -> String {
        format!(
            "The checks, jobs, tools and guards of this repository's {FILE} are held back: {}",
            self.why
        )
    }

    pub(super) fn how_it_is_accepted(&self) -> Option<String> {
        match self.why {
            WhyHeldBack::NeverAccepted | WhyHeldBack::RemoteChanged | WhyHeldBack::OtherVersion => {
                Some(format!("{HOW_IT_IS_ACCEPTED}: {}", line_to_type(&self.top)))
            }
            WhyHeldBack::Verifying | WhyHeldBack::Unreadable(_) => None,
        }
    }
}

impl Factory {
    pub fn reads_wf_toml(self) -> Factory {
        crate::logging::look_for_harness(self.crate_built_from().map(|(manifest, _)| manifest));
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

    pub fn giving_guides_with(self, gives_guides: Option<GivesGuides>) -> Factory {
        Factory {
            gives_guides,
            ..self
        }
    }

    pub(super) fn plain_wf() -> Factory {
        Factory {
            built: Built::NotHere,
            ..Factory::new(PLAIN_WF)
        }
    }

    fn of_the_file_in(top: &Path) -> Option<Factory> {
        top.join(FILE).symlink_metadata().ok()?;
        let plain = Factory::plain_wf();
        Some(match read_file(top) {
            Err(refused) => plain.refusing_the_file(refused),
            Ok((_, file)) if crate::pinned_version::verifying() => {
                plain.holding_the_file_back(HeldBack {
                    top: top.to_path_buf(),
                    file,
                    why: WhyHeldBack::Verifying,
                })
            }
            Ok((text, file)) => match FileTrust::stands_of(top, &text) {
                Stands::Accepted => plain.with_the_file_read(file, top),
                Stands::HeldBack(why) => plain.holding_the_file_back(HeldBack {
                    top: top.to_path_buf(),
                    file,
                    why,
                }),
            },
        })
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
        let checks = match owner_checks_of(&read, &self.runs_ended_with_the_session) {
            Ok(checks) => checks,
            Err(why) => return self.refusing_the_private_file(why),
        };
        let fitted = self.fits_with_its_files().is_ok();
        let tools = ToolsOfAFile::of(file, &read);
        let (factory, of_the_file) = self.with_the_checks_and_jobs_of(checks, read, file, tools);
        let (checks, jobs) = (of_the_file.checks.clone(), of_the_file.jobs.clone());
        let job_targets = of_the_file.job_targets.clone();
        let mut factory = Factory {
            private_file: Some(Loaded::Whole(Box::new(of_the_file))),
            ..factory
        };
        if fitted && let Err(why) = factory.fits_with_its_files() {
            factory.owner_checks.drain(checks);
            factory.owner_jobs.drain(jobs);
            factory.job_targets.drain(job_targets);
            return factory.refusing_the_private_file(format!(
                "the checks of {} do not fit those of this repository: {why}",
                file.display()
            ));
        }
        factory
    }

    fn refusing_the_private_file(self, why: String) -> Factory {
        Factory {
            private_file: Some(Loaded::Refused(why)),
            ..self
        }
    }

    fn holding_the_file_back(self, held_back: HeldBack) -> Factory {
        Factory {
            harness_file: Some(Loaded::HeldBack(Box::new(held_back))),
            ..self
        }
    }

    pub(super) fn held_back(&self) -> Option<&HeldBack> {
        match &self.harness_file {
            Some(Loaded::HeldBack(held_back)) => Some(held_back),
            Some(Loaded::Whole(_) | Loaded::Refused(_)) | None => None,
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
        let tools = match &self.harness_file {
            Some(Loaded::Whole(shared)) => tools_in_both(
                &shared.tools,
                &shared.file,
                &ToolsOfAFile::of(private, read),
            ),
            _ => Vec::new(),
        };
        let twice: Vec<String> = checks.chain(jobs).chain(tools).collect();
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
        let tools = Sources {
            folders: private.tools.folder.iter().cloned().collect(),
            files: vec![private.tools.clone()],
        };
        let top = crate::logging::toplevel_by_files_or_git();
        Some(PrivateEntries::of(
            &private.file,
            &checks
                .map(|check| check.run.name.clone())
                .collect::<Vec<_>>(),
            &jobs.map(|job| job.name.clone()).collect::<Vec<_>>(),
            &top.map(|top| tools.names(&top)).unwrap_or_default(),
            &private
                .guards
                .names()
                .map(str::to_owned)
                .collect::<Vec<_>>(),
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

    pub(super) fn held_back_file(&self) -> Option<String> {
        let held_back = self.held_back()?;
        Some(format!(
            "{}. {HOW_IT_IS_ACCEPTED}:\n\n{}\n\nA session cannot do it for them: show them that line as it is. A session started after that has them.",
            held_back.what(),
            line_to_type(&held_back.top)
        ))
    }

    pub(super) fn held_back_commands(&self) -> Vec<(&str, Vec<String>)> {
        let Some(held_back) = self.held_back() else {
            return Vec::new();
        };
        let HarnessFile {
            references: _,
            checks,
            jobs,
            globs: _,
            tool_folder: _,
            tools: _,
            tool_mistakes: _,
            guards: _,
            guard_mistakes: _,
            guides_switched_on_line: _,
            declined: _,
        } = &held_back.file;
        let checks = checks.iter().map(|check| (&check.name, &check.runs));
        let jobs = jobs.iter().map(|job| (&job.name, &job.runs));
        checks
            .chain(jobs)
            .map(|(name, runs)| (name.as_str(), command_with_its_env(runs)))
            .collect()
    }

    pub(super) fn is_plain_wf(&self) -> bool {
        matches!(self.built, Built::NotHere)
    }

    fn with_the_file_of(self, top: &Path) -> Factory {
        match read_file(top) {
            Ok((_, read)) => self.with_the_file_read(read, top),
            Err(refused) => self.refusing_the_file(refused),
        }
    }

    fn with_the_file_read(self, read: HarnessFile, top: &Path) -> Factory {
        let checks = match owner_checks_of(&read, &self.runs_ended_with_the_session) {
            Ok(checks) => checks,
            Err(why) => return self.refusing_the_file(why),
        };
        let tools = ToolsOfAFile::of(Path::new(FILE), &read);
        let (factory, of_the_file) =
            self.with_the_checks_and_jobs_of(checks, read, &top.join(FILE), tools);
        Factory {
            harness_file: Some(Loaded::Whole(Box::new(of_the_file))),
            ..factory
        }
    }

    fn refusing_the_file(self, why: String) -> Factory {
        Factory {
            harness_file: Some(Loaded::Refused(why)),
            ..self
        }
    }

    fn with_the_checks_and_jobs_of(
        mut self,
        checks: Vec<OperatorCheck>,
        read: HarnessFile,
        file: &Path,
        tools: ToolsOfAFile,
    ) -> (Factory, OfTheFile) {
        let guards = GuardsOfAFile::of(&tools.file, &read);
        let (first_check, first_job) = (self.owner_checks.len(), self.owner_jobs.len());
        let first_target = self.job_targets.len();
        let runs_ended = self.runs_ended_with_the_session.clone();
        let lines_of_checks = read.checks.iter().map(|check| check.line).collect();
        self.owner_checks.extend(checks);
        for job in read.jobs {
            let command = command_with_its_env(&job.runs);
            let of = TargetsOf::Job(job.name.clone());
            let targets = listed_targets(of, &job.runs, &runs_ended);
            let takes = targets.map(|targets| TakesATarget::listed(&job.name, targets));
            self.owner_jobs.push(lane::Run {
                name: job.name,
                command,
                time_limit: job.runs.time_limit,
                memory_max: job.runs.memory_max,
                memory_needed: None,
                slots: job.runs.slots,
            });
            self.job_targets.extend(takes);
        }
        let of_the_file = OfTheFile {
            file: file.to_owned(),
            checks: first_check..self.owner_checks.len(),
            lines_of_checks,
            jobs: first_job..self.owner_jobs.len(),
            globs: read.globs,
            references: read.references,
            job_targets: first_target..self.job_targets.len(),
            tools,
            guards,
        };
        (self, of_the_file)
    }

    pub(super) fn references_in_files(&self) -> impl Iterator<Item = ReferencesInFile<'_>> {
        let held = self.held_back().map(|held| ReferencesInFile {
            path: Path::new(FILE),
            references: &held.file.references,
            globs: &held.file.globs,
            mistakes: &held.file.guard_mistakes,
        });
        let whole = self.whole_files().map(|file| ReferencesInFile {
            path: &file.tools.file,
            references: &file.references,
            globs: &file.globs,
            mistakes: &file.guards.mistakes,
        });
        held.into_iter().chain(whole)
    }

    pub(super) fn globs_that_match_no_file(&self) -> anyhow::Result<Vec<GlobOfNoFile>> {
        let shared = [(&self.harness_file, true), (&self.private_file, false)];
        let whole = shared
            .into_iter()
            .filter_map(|(file, is_shared)| match file {
                Some(Loaded::Whole(of_the_file)) if !of_the_file.globs.is_empty() => {
                    let file = match is_shared {
                        true => PathBuf::from(FILE),
                        false => of_the_file.file.clone(),
                    };
                    Some((file, of_the_file.globs.as_slice()))
                }
                _ => None,
            });
        crate::status::globs_that_match_no_file(&whole.collect::<Vec<_>>())
    }

    fn fits_with_its_files(&self) -> Result<(), String> {
        self.refused_owner_checks()
            .and_then(|()| self.refused_checks_by_eye())
    }

    fn whole_files(&self) -> impl Iterator<Item = &OfTheFile> {
        let files = [&self.harness_file, &self.private_file];
        files.into_iter().filter_map(|file| whole(file.as_ref()))
    }

    pub(super) fn read_from_files(&self) -> ReadFromFiles {
        let whole: Vec<&OfTheFile> = self.whole_files().collect();
        let checks = whole
            .iter()
            .filter_map(|file| self.owner_checks.get(file.checks.clone()))
            .flatten();
        let jobs = whole
            .iter()
            .filter_map(|file| self.owner_jobs.get(file.jobs.clone()))
            .flatten();
        ReadFromFiles {
            script_folders: self.script_folders.clone(),
            reads_a_harness_file: self.harness_file.is_some(),
            checks: checks.map(|check| check.run.name.clone()).collect(),
            jobs: jobs.map(|job| job.name.clone()).collect(),
            guards: whole
                .iter()
                .flat_map(|file| file.guards.names())
                .map(str::to_owned)
                .collect(),
        }
    }

    pub(super) fn places_that_name_the_check(&self, name: &str) -> Vec<String> {
        let shared = whole(self.harness_file.as_ref()).map(|file| (String::from(FILE), file));
        let private = whole(self.private_file.as_ref());
        let private = private.map(|file| (file.file.display().to_string(), file));
        let files = shared.into_iter().chain(private);
        let in_the_files = files.flat_map(|(shown, of_the_file)| {
            let checks = self.owner_checks.get(of_the_file.checks.clone());
            checks
                .unwrap_or_default()
                .iter()
                .zip(&of_the_file.lines_of_checks)
                .filter(|(check, _)| check.run.name == name)
                .map(move |(_, line)| format!("{shown}:{line}"))
        });
        let in_rust = self.places.checks.iter();
        let in_rust = in_rust
            .filter(|(named, _)| named == name)
            .map(|(_, at)| format!("{}:{}", at.file(), at.line()));
        in_the_files.chain(in_rust).collect()
    }

    pub(super) fn write_crate(&self, asked: &WriteCrateAsked, out: Output) -> anyhow::Result<()> {
        if !self.is_plain_wf() {
            anyhow::bail!(
                "{} is a factory in a Rust crate already. Call .reads_wf_toml() for the checks, jobs, tools and guards of {FILE}. To honour guides = true, add the guides dependency and call .giving_guides_with(Some(guides::register))",
                self.name
            );
        }
        if let Some(Loaded::Refused(why)) = &self.harness_file {
            anyhow::bail!("{why}");
        }
        out.show(&crate::install::write_crate_for_the_file(asked)?)
    }

    pub(super) fn tools_of_the_files(&self) -> impl Iterator<Item = &ToolsOfAFile> {
        self.whole_files().map(|of_the_file| &of_the_file.tools)
    }

    pub(super) fn guards_in_files(&self) -> impl Iterator<Item = &GuardsOfAFile> {
        self.whole_files().map(|of_the_file| &of_the_file.guards)
    }

    pub(super) fn refused_file(&self) -> Result<(), String> {
        let files = [&self.harness_file, &self.private_file];
        let refused = files.into_iter().filter_map(|file| match file {
            Some(Loaded::Refused(why)) => Some(why.as_str()),
            Some(Loaded::Whole(_) | Loaded::HeldBack(_)) | None => None,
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
        let job_targets = of_the_file.job_targets.clone();
        self.owner_checks.drain(checks);
        self.owner_jobs.drain(jobs);
        self.job_targets.drain(job_targets);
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
            "The checks, jobs, tools and guards of {whose} {FILE} are left out of its harness, {}, because the file cannot be used. The rest of the harness, the guards in its code included, works without the file. Mend it to have them back.\n{why}",
            self.name
        ))
    }

    pub(super) fn refuse_what_needs_the_file(&self, cli: &FactoryCli) -> anyhow::Result<()> {
        let lists_every_factory = cli.machine.as_deref() == Some("");
        let moves_the_pin = self.is_plain_wf() && matches!(cli.command, FactoryCommand::Update(_));
        if goes_on_without_the_file(&cli.command) || lists_every_factory || moves_the_pin {
            return Ok(());
        }
        self.refused_file().map_err(anyhow::Error::msg)?;
        match (self.held_back_file(), &cli.command) {
            (None, _)
            | (_, FactoryCommand::Mcp(_) | FactoryCommand::At(_) | FactoryCommand::Hosts(_)) => {
                Ok(())
            }
            (Some(held_back), FactoryCommand::Status(_)) => {
                crate::output::step(&held_back);
                Ok(())
            }
            (Some(held_back), _) => Err(anyhow::Error::msg(held_back)),
        }
    }

    pub(super) fn refuse_what_needs_a_crate(&self, command: &FactoryCommand) -> anyhow::Result<()> {
        match command.works_units_as() {
            Some(name) if self.is_plain_wf() => anyhow::bail!(
                "{name} needs a program that works units, and a {FILE} holds only checks, jobs, tools and guards: a Rust crate is needed for it, and `wf write-crate NAME` writes one that keeps this file"
            ),
            _ => Ok(()),
        }
    }
}

fn whole(file: Option<&Loaded>) -> Option<&OfTheFile> {
    match file {
        Some(Loaded::Whole(of_the_file)) => Some(of_the_file),
        Some(Loaded::Refused(_) | Loaded::HeldBack(_)) | None => None,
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

pub(crate) fn tools_left_out_of_the_file(text: &str, file: &Path) -> Result<Vec<LeftOut>, String> {
    let read = HarnessFile::parse(text).map_err(|mistakes| mistakes.to_string())?;
    let read = takes_no_word_of_wfs(read, file)?;
    let top = file.parent().unwrap_or(Path::new(""));
    let factory = Factory::plain_wf().with_the_file_read(read, top);
    factory.refused_file()?;
    factory.fits_with_its_files()?;
    let found = factory.script_tools_in(top, &os::RunsWithInput::default());
    Ok(found.left_out)
}

pub(super) fn line_to_type(top: &Path) -> String {
    let program = crate::person_command::this_program_from_any_folder();
    format!(
        "cd {} && {} {TRUST}",
        shell_join(&[top.to_string_lossy().into_owned()]),
        program.unwrap_or_else(|| String::from(PLAIN_WF))
    )
}

pub(super) fn read_file(top: &Path) -> Result<(String, HarnessFile), String> {
    let file = top.join(FILE);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(format!(
                "there is no {}, which this factory reads: write one, starting with format = {}",
                file.display(),
                harness_file::NEWEST_FORMAT
            ));
        }
        Err(error) => return Err(format!("cannot read {}: {error}", file.display())),
    };
    let read = HarnessFile::parse(&text).map_err(|mistakes| mistakes.to_string())?;
    Ok((text, takes_no_word_of_wfs(read, &file)?))
}

fn goes_on_without_the_file(command: &FactoryCommand) -> bool {
    match command {
        FactoryCommand::Mcp(args) => serves_a_session_wf_started(args),
        FactoryCommand::Wf(_)
        | FactoryCommand::Hook(_)
        | FactoryCommand::GitHook(_)
        | FactoryCommand::Verify
        | FactoryCommand::Doctor(_)
        | FactoryCommand::Guards(_)
        | FactoryCommand::Down(_)
        | FactoryCommand::RunByPerson { .. }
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

fn owner_checks_of(
    file: &HarnessFile,
    ended_with_the_session: &os::RunsWithInput,
) -> Result<Vec<OperatorCheck>, String> {
    let checks = file.checks.iter();
    let checks = checks.map(|check| owner_check_of(check, ended_with_the_session));
    let checks: Result<_, _> = checks.collect();
    checks.map_err(|why| why.to_string())
}

fn owner_check_of(
    check: &harness_file::Check,
    ended_with_the_session: &os::RunsWithInput,
) -> Result<OperatorCheck, lane::Error> {
    let runs = &check.runs;
    let owners = OperatorCheck::from(lane::RunCheck {
        name: check.name.clone(),
        command: command_with_its_env(runs),
        time_limit: runs.time_limit,
        memory_max: runs.memory_max,
        memory_needed: None,
        slots: runs.slots.clone(),
        keyed: None,
        red_at_base: None,
        must_run_tests: lane::MustRunTests::OnATarget,
    })
    .covers(&check.only_for)?
    .does_not_cover(&check.not_for)?;
    let of = TargetsOf::Check(check.name.clone());
    let owners = match listed_targets(of, runs, ended_with_the_session) {
        Some(targets) => owners.on_a_listed_target(targets),
        None => owners,
    };
    match &check.ready {
        Some(ready) => owners.only_when_ready(readiness_of(ready)),
        None => Ok(owners),
    }
}

fn readiness_of(ready: &Ready) -> Readiness {
    let remedy = match &ready.remedy {
        harness_file::Remedy::Job(job) => Remedy::job(job),
        harness_file::Remedy::Command(command) => {
            Remedy::words(&format!("Run `{}`", command_in_words(command)))
        }
    };
    match &ready.told_by {
        ToldBy::Command(command) => Readiness::told_by(command.words(), remedy),
        ToldBy::SameAsLocked { lock, installed } => {
            Readiness::installed_as_locked(lock, installed, remedy)
        }
    }
}

fn listed_targets(
    of: TargetsOf,
    runs: &Runs,
    ended_with_the_session: &os::RunsWithInput,
) -> Option<ListedTargets> {
    Some(match runs.targets.as_ref()? {
        Targets::Matching(pattern) => ListedTargets::matching(of, pattern),
        Targets::PrintedBy(command) => {
            ListedTargets::printed_by(of, with_the_env_of(runs, command), ended_with_the_session)
        }
    })
}

fn command_with_its_env(runs: &Runs) -> Vec<String> {
    with_the_env_of(runs, &runs.command)
}

fn with_the_env_of(runs: &Runs, command: &Command) -> Vec<String> {
    let command = command.words();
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

    use lane::{OperatorCheck, Readiness, Remedy};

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
        let more = loaded().operator_check(lane::RunCheck {
            name: String::from("tests"),
            ..lint_of_its_own()
        });
        assert_eq!(check_names(&more), ["lint", "tests"]);
        assert_eq!(refused(more), "");
        let twice = refused(loaded().operator_check(lint_of_its_own()));
        let named_at =
            "two of the checks for sessions someone opened are named \"lint\", at wf.toml:3 and ";
        assert!(twice.contains(named_at), "{twice}");
        let in_rust = twice.split_once(named_at).unwrap().1;
        assert!(in_rust.contains("harness_file.rs:"), "{twice}");
        let clashes = loaded()
            .operator_check(lint_of_its_own())
            .checked()
            .unwrap();
        assert_eq!(check_names(&clashes), ["lint"]);
        assert!(clashes.refused_file().is_err());
        let twice_in_rust = Factory::new("x")
            .operator_check(lint_of_its_own())
            .operator_check(lint_of_its_own())
            .with_the_file_of(top.path());
        assert!(twice_in_rust.checked().is_err());
        let no_crate = loaded().install().unwrap_err().to_string();
        assert!(no_crate.contains("add .built_from("), "{no_crate}");
    }

    #[test]
    fn a_guard_from_a_file_keeps_its_advice_line_and_has_no_rust_declaration() {
        let top = holding(
            r#"format = 1
[[guard]]
name = "heavy"
commands = ["make"]
answer = "warn"
reason = "It takes too much."
instead = "Call run_check with check gone."
"#,
        );
        let factory = Factory::new("x")
            .with_the_file_of(top.path())
            .checked()
            .unwrap();
        assert!(!factory.places.guards.contains_key("heavy"));
        let file = factory.references_in_files().next().unwrap();
        assert_eq!(file.path, std::path::Path::new(FILE));
        assert_eq!(file.references.advice[0].line, 7);
    }

    #[test]
    fn paths_and_readiness_in_the_file_are_those_a_rust_factory_declares() {
        let top = holding(
            "format = 1\n\n[ready]\nlock = \"a.lock\"\ninstalled = \"b/a.lock\"\nremedy = \"install\"\n\n[check.lint]\ncommand = \"true\"\ntime = \"1m\"\nfor = [\"web/**\"]\nnot_for = [\"**/*.md\"]\n\n[check.types]\ncommand = \"true\"\ntime = \"1m\"\nready = { command = \"looks | well\", remedy = [\"npm\", \"ci\"] }\n\n[check.links]\ncommand = \"true\"\ntime = \"1m\"\nready = false\n\n[job.install]\ncommand = \"true\"\ntime = \"1m\"\n",
        );
        let read = Factory::new("x").with_the_file_of(top.path());
        assert_eq!(read.refused_file(), Ok(()));
        let named = |name: &str| {
            let command = ["sh", "-c", "true"].map(String::from).to_vec();
            OperatorCheck::from(lane::RunCheck {
                name: name.to_owned(),
                command,
                ..lint_of_its_own()
            })
        };
        let lint = named("lint")
            .covers(["web/**"])
            .and_then(|lint| lint.does_not_cover(["**/*.md"]))
            .and_then(|lint| {
                lint.only_when_ready(Readiness::installed_as_locked(
                    "a.lock",
                    "b/a.lock",
                    Remedy::job("install"),
                ))
            });
        let types = named("types").only_when_ready(Readiness::told_by(
            ["sh", "-c", "looks | well"],
            Remedy::words("Run `npm ci`"),
        ));
        assert_eq!(
            read.owner_checks,
            [lint.unwrap(), types.unwrap(), named("links")]
        );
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
        let private = top.path().join(FILE);
        let beside_a_private_file = Factory::new("x")
            .check_by_eye(by_eye("lint"))
            .with_the_private_file(&private);
        assert!(check_names(&beside_a_private_file).is_empty());
        let why = beside_a_private_file.refused_file().unwrap_err();
        let both = format!("at {}:3 and {}:", private.display(), file!());
        assert!(why.contains(&both), "{why}");
    }

    #[test]
    fn names_of_the_private_file_are_known_as_read_from_a_file_and_not_compiled_in() {
        let shared = holding(ONE_CHECK);
        let private = holding(
            "format = 1\n\n[check.mine]\ncommand = \"true\"\ntime = \"1m\"\n\n[job.sweep]\ncommand = \"true\"\ntime = \"1m\"\n",
        );
        let names = Factory::new("x")
            .with_the_file_of(shared.path())
            .with_the_private_file(&private.path().join(FILE))
            .read_from_files();
        assert_eq!(Vec::from_iter(&names.checks), ["lint", "mine"]);
        assert_eq!(Vec::from_iter(&names.jobs), ["sweep"]);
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
