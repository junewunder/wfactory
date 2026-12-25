pub(crate) mod packs;
mod past;
pub(crate) mod refusals;
mod script_line;
pub(crate) mod standing;

use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use globset::GlobBuilder;
use jiff::Timestamp;

use self::packs::InForce;
use self::refusals::{RefusedCall, Settled};
use self::script_line::ScriptLine;
use self::standing::Tried;
use crate::hand::Hand;
use crate::hook::hearing::{Ask, Asking, Failure};
use crate::hook::{self, App, Call, Event, Moment};
use crate::panics::caught;
use crate::report::shell::{
    FilesRun, Loop, Ran, RanIn, ScriptRun, Scripts, Sight, UpTo, files_written_seen, ran_here,
    read_through, was_there,
};

pub use self::packs::Pack;
pub use self::past::{CheckoutsThen, InThePast};
pub use self::refusals::{DIR as REFUSALS_DIR, KeptRefusals, forget_refusals, kept_refusals};
pub use crate::install::{HOOK_LAUNCHER, HOOK_LAUNCHER_MARK, where_it_is_or_would_be};

pub(crate) const FIRED_EVENT: &str = "guard.fired";
const SOFTENED: &str =
    "The call goes through: this guard would refuse it, but the factory has it only warn.";
const PASSES_AGAIN: &str = "Sent again, the same call passes.";
pub(crate) const ALLOWS_ITSELF: &str = "allows-itself";
const GIT_FOUND_NO_REPOSITORY: &str = "not a git repository";

pub type FollowsCommands = fn(&Followed<'_>, &Hand<'_, ()>) -> anyhow::Result<Vec<ToLog>>;

pub type ToLog = Box<dyn FnOnce()>;

#[derive(Debug, Clone, Copy)]
pub struct Followed<'a> {
    pub event: &'a Event,
    pub has_spoken: bool,
    pub is_refused: bool,
}

impl Followed<'_> {
    pub fn ran_in_folders(&self) -> Vec<RanIn> {
        let (Moment::BeforeTool(call) | Moment::AfterTool { call, .. }) = &self.event.moment else {
            return Vec::new();
        };
        let Some(command) = self.event.app.shell_command(call) else {
            return Vec::new();
        };
        let scripts = Scripts::default();
        let sight = Sight {
            files_run: FilesRun::OnDisk(&scripts),
            ..Sight::of_the_call_alone()
        };
        ran_here(read_through(command, &self.event.folder, sight).reading)
    }
}

pub type LooksAgain = fn(&Asked<'_>, &Hand<'_, ()>) -> anyhow::Result<Option<Found>>;

#[derive(Debug, Clone)]
pub struct Guard {
    pub name: String,
    pub stops: Pattern,
    pub answer: Answer,
    pub advice: Advice,
    pub examples: Examples,
    pub looks_again: Option<LooksAgain>,
    pub follows_commands: Option<FollowsCommands>,
}

#[derive(Debug, Clone)]
pub enum Pattern {
    Runs(Vec<CommandLine>),
    Edits(Vec<String>),
    Writes(Vec<String>),
    Where(fn(&Asked<'_>) -> bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLine {
    pub program: String,
    pub arguments_in_order: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Answer {
    Refuse,
    RefuseOnce,
    Warn,
}

impl Answer {
    fn refuses(self) -> bool {
        match self {
            Answer::Refuse | Answer::RefuseOnce => true,
            Answer::Warn => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advice {
    pub reason: String,
    pub instead: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub answer: Answer,
    pub advice: Advice,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Examples {
    pub stopped: Vec<Example>,
    pub let_through: Vec<Example>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Example {
    Runs(String),
    Edits(PathBuf),
}

pub struct Asked<'a> {
    event: &'a Event,
    call: &'a Call,
    files_run: FilesRun<'a>,
    up_to: Option<UpTo>,
    read: OnceCell<ReadCall>,
    edits: OnceCell<Vec<Edited>>,
    written: OnceCell<Vec<Edited>>,
    answer_by: Option<Instant>,
    checkouts_then: Option<&'a CheckoutsThen>,
}

struct ReadCall {
    ran: Vec<Ran>,
    ran_in_folders: Vec<RanIn>,
    loops: Vec<Loop>,
    scripts: Vec<ScriptRun>,
}

#[derive(Clone)]
struct Edited {
    named: PathBuf,
    file: PathBuf,
    in_checkout: Option<PathBuf>,
    is_only_removed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangedFile<'a> {
    pub file: &'a Path,
    pub in_checkout: Option<&'a Path>,
}

impl Edited {
    fn of(named: PathBuf, folder: &Path) -> Edited {
        let file = where_it_is_or_would_be(&named);
        let top = file
            .ancestors()
            .skip(1)
            .find(|above| above.join(".git").exists())
            .map_or_else(|| where_it_is_or_would_be(folder), Path::to_path_buf);
        Edited {
            in_checkout: file.strip_prefix(top).ok().map(Path::to_path_buf),
            file,
            named,
            is_only_removed: false,
        }
    }
}

impl CommandLine {
    pub fn new(program: &str, arguments_in_order: &[&str]) -> CommandLine {
        CommandLine {
            program: program.to_owned(),
            arguments_in_order: arguments_in_order
                .iter()
                .map(|argument| (*argument).to_owned())
                .collect(),
        }
    }

    fn is_run_by(&self, ran: &Ran) -> bool {
        let mut given = ran.args.iter();
        ran.program == self.program
            && self
                .arguments_in_order
                .iter()
                .all(|wanted| given.any(|argument| argument == wanted))
    }
}

impl Example {
    pub fn runs(command: &str) -> Example {
        Example::Runs(command.to_owned())
    }

    pub fn edits(path_in_checkout: &str) -> Example {
        Example::Edits(PathBuf::from(path_in_checkout))
    }

    fn event(&self) -> Event {
        let app = App::ClaudeCode;
        Event {
            app,
            session: String::from("example"),
            subagent: None,
            folder: PathBuf::from("/an-example-checkout"),
            step: None,
            moment: Moment::BeforeTool(match self {
                Example::Runs(command) => app.call_that_runs(command),
                Example::Edits(path) => app.call_that_edits(path),
            }),
        }
    }
}

impl<'a> Asked<'a> {
    fn of(event: &'a Event, answer_by: Option<Instant>) -> Option<Asked<'a>> {
        match &event.moment {
            Moment::BeforeTool(call) => Some(Asked {
                event,
                call,
                files_run: FilesRun::WrittenByTheCall,
                up_to: None,
                read: OnceCell::new(),
                edits: OnceCell::new(),
                written: OnceCell::new(),
                answer_by,
                checkouts_then: None,
            }),
            _ => None,
        }
    }

    fn opening(self, scripts: &'a Scripts) -> Asked<'a> {
        Asked {
            files_run: FilesRun::OnDisk(scripts),
            ..self
        }
    }

    fn reading_scripts_up_to(&self, up_to: UpTo, answer_by: Option<Instant>) -> Asked<'a> {
        Asked {
            event: self.event,
            call: self.call,
            files_run: self.files_run,
            up_to: Some(up_to),
            read: OnceCell::new(),
            edits: OnceCell::new(),
            written: OnceCell::new(),
            answer_by,
            checkouts_then: self.checkouts_then,
        }
    }

    fn sight(&self) -> Sight<'a> {
        let mut sight = Sight::of_the_call_alone();
        sight.files_run = self.files_run;
        sight.up_to = self.up_to;
        if self.checkouts_then.is_some() {
            sight.is_there = was_there;
        }
        sight
    }

    fn read(&self) -> &ReadCall {
        self.read.get_or_init(|| {
            let command = self.command().unwrap_or_default();
            let through = read_through(command, &self.event.folder, self.sight());
            let loops = through.reading.loops.clone();
            let ran_in_folders = ran_here(through.reading);
            ReadCall {
                ran: ran_in_folders
                    .iter()
                    .map(|found| found.ran.clone())
                    .collect(),
                ran_in_folders,
                loops,
                scripts: through.scripts,
            }
        })
    }

    pub fn event(&self) -> &Event {
        self.event
    }

    pub fn call(&self) -> &Call {
        self.call
    }

    pub fn time_left(&self) -> Option<Duration> {
        self.answer_by
            .map(|by| by.saturating_duration_since(os::call_began()))
    }

    pub fn command(&self) -> Option<&str> {
        self.event.app.shell_command(self.call)
    }

    pub fn is_only_to_find_the_line(&self) -> bool {
        self.up_to.is_some()
    }

    pub fn goes_into_a_script(&self) -> bool {
        !self.read().scripts.is_empty()
    }

    pub fn command_and_scripts(&self) -> Option<String> {
        let command = self.command()?.to_owned();
        let scripts = self.read().scripts.iter();
        Some(scripts.fold(command, |text, script| text + "\n" + &script.in_shell))
    }

    pub fn ran(&self) -> &[Ran] {
        &self.read().ran
    }

    pub fn ran_in_folders(&self) -> Vec<RanIn> {
        self.read().ran_in_folders.clone()
    }

    pub fn loops(&self) -> Vec<Loop> {
        self.read().loops.clone()
    }

    pub fn ran_with_folders_as_named(&self) -> Vec<RanIn> {
        let sight = Sight {
            keeps_variables_in_folders: true,
            ..self.sight()
        };
        self.command().map_or_else(Vec::new, |command| {
            ran_here(read_through(command, &self.event.folder, sight).reading)
        })
    }

    pub fn edited_files(&self) -> Vec<&Path> {
        self.edits()
            .iter()
            .map(|edited| edited.file.as_path())
            .collect()
    }

    pub fn edited_paths_in_checkout(&self) -> Vec<&Path> {
        self.edits()
            .iter()
            .filter_map(|edited| edited.in_checkout.as_deref())
            .collect()
    }

    pub fn written_files(&self) -> Vec<&Path> {
        self.written()
            .iter()
            .map(|written| written.file.as_path())
            .collect()
    }

    pub fn changed_files(&self) -> Vec<ChangedFile<'_>> {
        self.written()
            .iter()
            .filter(|written| !written.is_only_removed)
            .map(|written| ChangedFile {
                file: &written.file,
                in_checkout: written.in_checkout.as_deref(),
            })
            .collect()
    }

    pub fn written_files_as_named(&self) -> Vec<&Path> {
        self.written()
            .iter()
            .map(|written| written.named.as_path())
            .collect()
    }

    fn edited(&self, file: &Path) -> Edited {
        let folder = &self.event.folder;
        match self.checkouts_then {
            Some(checkouts) => Edited::in_the_past(file, folder, checkouts),
            None => Edited::of(folder.join(file), folder),
        }
    }

    fn edits(&self) -> &[Edited] {
        self.edits.get_or_init(|| {
            let named = self.event.app.edited_files(self.call);
            named.into_iter().map(|file| self.edited(file)).collect()
        })
    }

    fn written(&self) -> &[Edited] {
        self.written.get_or_init(|| {
            let by_the_shell = self
                .command()
                .map(|command| files_written_seen(command, &self.event.folder, self.sight()))
                .unwrap_or_default();
            let edited = self.event.app.edited_files(self.call);
            let mut removed = self.event.app.removed_files(self.call);
            removed.extend(by_the_shell.only_removed.iter().map(PathBuf::as_path));
            edited
                .into_iter()
                .chain(by_the_shell.named.iter().map(PathBuf::as_path))
                .map(|file| Edited {
                    is_only_removed: removed.contains(&file),
                    ..self.edited(file)
                })
                .collect()
        })
    }

    fn in_words(&self) -> Option<String> {
        self.command().map(str::to_owned).or_else(|| {
            let files: Vec<String> = self
                .edits()
                .iter()
                .map(|edited| edited.file.display().to_string())
                .collect();
            (!files.is_empty()).then(|| files.join(", "))
        })
    }
}

impl Pattern {
    fn matches(&self, asked: &Asked<'_>) -> anyhow::Result<bool> {
        Ok(match self {
            Pattern::Runs(commands) => asked
                .ran()
                .iter()
                .any(|ran| commands.iter().any(|command| command.is_run_by(ran))),
            Pattern::Edits(globs) => any_is_in(asked.edits(), globs)?,
            Pattern::Writes(globs) => any_is_in(asked.written(), globs)?,
            Pattern::Where(matches) => matches(asked),
        })
    }
}

fn any_is_in(files: &[Edited], globs: &[String]) -> anyhow::Result<bool> {
    if files.is_empty() {
        return Ok(false);
    }
    for glob in globs {
        let matcher = GlobBuilder::new(glob)
            .literal_separator(true)
            .build()
            .with_context(|| format!("cannot read the glob {glob:?}"))?
            .compile_matcher();
        let from_the_root = Path::new(glob).is_absolute();
        let is_in = |file: &Edited| {
            if from_the_root {
                matcher.is_match(&file.file)
            } else {
                file.in_checkout
                    .as_deref()
                    .is_some_and(|path| matcher.is_match(path))
            }
        };
        if files.iter().any(is_in) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn unless_it_panics<T>(run: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    caught(run).unwrap_or_else(|panicked| Err(anyhow::anyhow!("it panicked: {}", panicked.words)))
}

fn nothing_where_there_is_no_repository(
    found: anyhow::Result<Option<FoundAt>>,
) -> anyhow::Result<Option<FoundAt>> {
    found.or_else(|error| {
        let asked_git_elsewhere = format!("{error:#}").contains(GIT_FOUND_NO_REPOSITORY);
        if asked_git_elsewhere {
            Ok(None)
        } else {
            Err(error)
        }
    })
}

struct Fired<'g> {
    guard: &'g Guard,
    found: Found,
    script_line: Option<ScriptLine>,
    would_refuse_unsoftened: bool,
}

impl Fired<'_> {
    fn refuses(&self) -> bool {
        self.found.answer.refuses()
    }

    fn words(&self, call_goes_through: bool) -> String {
        let Advice { reason, instead } = &self.found.advice;
        let reason = match &self.script_line {
            Some(line) => format!("Found in {line}, a script this call runs. {reason}"),
            None => reason.clone(),
        };
        if self.would_refuse_unsoftened && call_goes_through {
            format!("{SOFTENED} {reason} {instead}")
        } else if self.found.answer == Answer::RefuseOnce {
            format!("{reason} {instead} {PASSES_AGAIN}")
        } else {
            format!("{reason} {instead}")
        }
    }
}

fn words_kept(event: &Event, state_dir: &Path) -> Option<String> {
    Asked::of(event, None)
        .and_then(|asked| asked.in_words())
        .filter(|_| lane::forgotten_on_request(state_dir, &event.session).is_none())
}

fn how_a_person_allows(code: &str, factory: &str) -> String {
    format!(
        "If the call is right all the same, ask the person, who alone can let it through. Within {:#} they type this in a terminal of their own, and then this same call passes once: {factory} guards allow {code}",
        refusals::HOLDS_FOR
    )
}

pub(crate) fn that_only_a_person_allows(programs: &[&str]) -> Guard {
    let arguments = ["guards", "allow"];
    let by_cargo = CommandLine::new("cargo", &["run", "--", "guards", "allow"]);
    let commands = programs
        .iter()
        .map(|program| CommandLine::new(program, &arguments))
        .chain([by_cargo])
        .collect();
    let program = programs.first().copied().unwrap_or_default();
    let each = |forms: &[&str]| {
        forms
            .iter()
            .map(|form| Example::Runs(form.replace("PROGRAM", program)))
            .collect()
    };
    Guard {
        name: ALLOWS_ITSELF.to_owned(),
        stops: Pattern::Runs(commands),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from(
                "Only a person lets a refused call through, never the session it was refused to.",
            ),
            instead: String::from(
                "Ask the person to type this command in a terminal of their own, or do what the refusal named in place of the call.",
            ),
        },
        examples: Examples {
            stopped: each(&[
                "PROGRAM guards allow k7qmx",
                "cd a && ./target/release/PROGRAM --json guards allow k7qmx --for 2h",
                "sh -c 'PROGRAM guards allow k7qmx'",
                "cargo run -q -p harness -- guards allow k7qmx",
            ]),
            let_through: each(&[
                "PROGRAM guards allow-list",
                "PROGRAM status",
                "echo 'PROGRAM guards allow k7qmx'",
                "git commit -m 'Say when to type PROGRAM guards allow'",
                "cargo test -p guards allow",
            ]),
        },
        looks_again: None,
        follows_commands: None,
    }
}

struct FoundAt {
    found: Found,
    script_line: Option<ScriptLine>,
}

struct Broken<'g> {
    guard: &'g Guard,
    failure: Failure,
    took: Duration,
}

pub(crate) struct Judged<'g> {
    guards: &'g [InForce],
    fired: Vec<Fired<'g>>,
    broken: Vec<Broken<'g>>,
    scripts: Arc<Scripts>,
    limit: Duration,
}

pub(crate) struct Judging<'g> {
    guards: &'g [InForce],
    asking: Asking<Option<FoundAt>>,
    scripts: Arc<Scripts>,
    limit: Duration,
}

impl<'g> Judging<'g> {
    pub(crate) fn all_at_once<L>(
        guards: &'g [InForce],
        event: &Arc<Event>,
        look_again: L,
        limit: Duration,
    ) -> Judging<'g>
    where
        L: Fn(LooksAgain, &Asked<'_>) -> anyhow::Result<Option<Found>> + Clone + Send + 'static,
    {
        let guards = match event.moment {
            Moment::BeforeTool(_) => guards,
            _ => &[],
        };
        let answer_by = os::call_began() + limit;
        let scripts = Arc::new(Scripts::default());
        let asked = guards.iter().map(|InForce { guard, .. }| {
            let name = guard.name.clone();
            let (guard, event, look_again) = (guard.clone(), Arc::clone(event), look_again.clone());
            let scripts = Arc::clone(&scripts);
            let ask: Ask<Option<FoundAt>> = Box::new(move || {
                let asked = Asked::of(&event, Some(answer_by)).map(|asked| asked.opening(&scripts));
                nothing_where_there_is_no_repository(
                    asked.map_or(Ok(None), |asked| guard.finds(&asked, look_again)),
                )
            });
            (name, ask)
        });
        Judging {
            guards,
            asking: Asking::all_at_once(asked, limit),
            scripts,
            limit,
        }
    }

    pub(crate) fn judged(self) -> Judged<'g> {
        let mut judged = Judged {
            guards: self.guards,
            fired: Vec::new(),
            broken: Vec::new(),
            scripts: self.scripts,
            limit: self.limit,
        };
        for (InForce { guard, softened }, said) in self.guards.iter().zip(self.asking.said()) {
            match said.answer {
                Ok(None) => {}
                Ok(Some(FoundAt {
                    mut found,
                    script_line,
                })) => {
                    let would_refuse_unsoftened = *softened && found.answer.refuses();
                    if would_refuse_unsoftened {
                        found.answer = Answer::Warn;
                    }
                    judged.fired.push(Fired {
                        guard,
                        found,
                        script_line,
                        would_refuse_unsoftened,
                    });
                }
                Err(failure) => judged.broken.push(Broken {
                    guard,
                    failure,
                    took: said.took,
                }),
            }
        }
        judged
    }
}

impl Judged<'_> {
    pub(crate) fn tried(&self, input_of: Option<(App, Result<(), String>)>) -> Tried {
        let how_it_went = |guard: &Guard| {
            let broken = self
                .broken
                .iter()
                .find(|broken| broken.guard.name == guard.name);
            broken.map_or(Ok(()), |broken| Err(self.why(broken)))
        };
        Tried {
            guards: self
                .guards
                .iter()
                .map(|InForce { guard, .. }| (guard.name.clone(), how_it_went(guard)))
                .collect(),
            input_of,
        }
    }

    fn why(&self, broken: &Broken<'_>) -> String {
        match &broken.failure {
            Failure::Error(error) => error.clone(),
            Failure::Panicked { at } => format!("it panicked at {at}"),
            Failure::OverTime => format!("it gave no answer within {:?}", self.limit),
        }
    }

    pub(crate) fn has_nothing_to_log(&self) -> bool {
        self.fired.is_empty() && self.broken.is_empty() && self.scripts.left_unread().is_empty()
    }

    pub(crate) fn settled(&self, event: &Event, state_dir: &Path, now: Timestamp) -> Settled {
        let refused_by = self
            .fired
            .iter()
            .filter(|fired| fired.found.answer == Answer::Refuse)
            .map(|fired| fired.guard.name.clone())
            .collect();
        let call = RefusedCall {
            event,
            refused_by,
            words: words_kept(event, state_dir),
        };
        refusals::settle(call, state_dir, now)
    }

    fn heard<'a>(&'a self, settled: &'a Settled) -> impl Iterator<Item = &'a Fired<'a>> + Clone {
        self.fired
            .iter()
            .filter(|fired| !settled.silent.contains(&fired.guard.name))
    }

    pub(crate) fn answer(&self, settled: &Settled, factory: &str) -> hook::Answer {
        let is_refused = self.heard(settled).any(Fired::refuses);
        let words: Vec<String> = self
            .heard(settled)
            .map(|fired| fired.words(!is_refused))
            .chain(
                settled
                    .code
                    .iter()
                    .map(|code| how_a_person_allows(code, factory)),
            )
            .collect();
        if words.is_empty() {
            return hook::Answer::Nothing;
        }
        let words = words.join("\n\n");
        if is_refused {
            hook::Answer::Refusal(words)
        } else {
            hook::Answer::ForAgent(words)
        }
    }

    pub(crate) fn log(&self, event: &Event, settled: &Settled, state_dir: &Path) {
        let keeps_words = lane::forgotten_on_request(state_dir, &event.session).is_none();
        let call = words_kept(event, state_dir);
        for Fired { guard, .. } in &self.fired {
            if settled.silent.contains(&guard.name) {
                tracing::info!(
                    name: "guard.kept_silent",
                    guard = guard.name,
                    session = event.session,
                    "guard.kept_silent"
                );
            }
        }
        for Fired {
            guard,
            found,
            script_line,
            ..
        } in self.heard(settled)
        {
            let answer: &str = found.answer.into();
            tracing::info!(
                name: "guard.fired",
                guard = guard.name,
                answer,
                session = event.session,
                subagent = event.subagent,
                unit = event.step.map(|step| step.unit.0),
                attempt = event.step.map(|step| step.attempt),
                effect = event.step.map(|step| step.effect),
                call,
                script = script_line.as_ref().filter(|_| keeps_words).map(ToString::to_string),
                instead = keeps_words.then_some(found.advice.instead.as_str()),
                "guard.fired"
            );
        }
        for (script, why) in self.scripts.left_unread() {
            let why: &str = why.into();
            tracing::info!(
                name: "guard.script_not_read",
                session = event.session,
                script = keeps_words.then(|| script.display().to_string()),
                why,
                "guard.script_not_read"
            );
        }
        for broken in &self.broken {
            tracing::warn!(
                name: "guard.broke",
                guard = broken.guard.name,
                why = self.why(broken),
                took_ms = u64::try_from(broken.took.as_millis()).unwrap_or(u64::MAX),
                "guard.broke"
            );
        }
    }
}

pub(crate) fn follow_commands(
    guards: &[InForce],
    judged: &Judged<'_>,
    (event, is_refused): (&Event, bool),
    hand: &Hand<'_, ()>,
) -> Vec<ToLog> {
    let mut to_log = Vec::new();
    if !event.is_about_a_command() || !hand.state_dir().exists() {
        return to_log;
    }
    for InForce { guard, .. } in guards {
        let Some(follows) = guard.follows_commands else {
            continue;
        };
        let has_spoken = judged
            .fired
            .iter()
            .any(|fired| fired.guard.name == guard.name);
        let followed = Followed {
            event,
            has_spoken,
            is_refused,
        };
        match unless_it_panics(|| follows(&followed, hand)) {
            Ok(more) => to_log.extend(more),
            Err(error) => {
                let guard = guard.name.clone();
                to_log.push(Box::new(move || {
                    tracing::warn!(name: "guard.not_followed", guard, error = format!("{error:#}"), "guard.not_followed");
                }));
            }
        }
    }
    to_log
}

impl Guard {
    fn finds(
        &self,
        asked: &Asked<'_>,
        look_again: impl Fn(LooksAgain, &Asked<'_>) -> anyhow::Result<Option<Found>>,
    ) -> anyhow::Result<Option<FoundAt>> {
        if !self.stops.matches(asked)? {
            return Ok(None);
        }
        let began = os::call_began();
        let found = match self.looks_again {
            None => Some(Found {
                answer: self.answer,
                advice: self.advice.clone(),
            }),
            Some(looks) => look_again(looks, asked)?,
        };
        Ok(found.map(|found| FoundAt {
            script_line: self.script_line(asked, &found, began.elapsed(), look_again),
            found,
        }))
    }

    pub fn matches_example(&self, example: &Example) -> anyhow::Result<bool> {
        let event = example.event();
        unless_it_panics(|| {
            Asked::of(&event, None).map_or(Ok(false), |asked| self.stops.matches(&asked))
        })
    }

    fn faults(&self) -> Vec<String> {
        let name = &self.name;
        let blanks = [
            (name, "name", "a name, which the log calls it by"),
            (
                &self.advice.reason,
                "reason",
                "what goes wrong when the call runs",
            ),
            (
                &self.advice.instead,
                "instead",
                "what works in place of the call, for a session that cannot allow it",
            ),
        ];
        let blanks = blanks
            .into_iter()
            .filter(|(text, ..)| text.trim().is_empty())
            .map(|(_, field, says)| format!("the guard {name:?} has no {field}: give it {says}"));
        let Examples {
            stopped,
            let_through,
        } = &self.examples;
        let none = [(stopped, "stopped"), (let_through, "let_through")]
            .into_iter()
            .filter(|(examples, _)| examples.is_empty())
            .map(|(_, list)| {
                format!(
                    "the guard {name:?} has no example in {list}: add a call to examples.{list}"
                )
            });
        let wrong = stopped
            .iter()
            .map(|example| (example, true))
            .chain(let_through.iter().map(|example| (example, false)))
            .filter_map(|(example, wanted)| match self.matches_example(example) {
                Ok(matched) if matched == wanted => None,
                Ok(true) => Some(format!(
                    "the guard {name:?} stops {example:?}, which its examples say it lets through: correct its pattern or the example"
                )),
                Ok(false) => Some(format!(
                    "the guard {name:?} lets {example:?} through, which its examples say it stops: correct its pattern or the example"
                )),
                Err(error) => Some(format!("the guard {name:?} fails on {example:?}: {error:#}")),
            });
        blanks.chain(none).chain(wrong).collect()
    }
}

pub fn faults(guards: &[Guard]) -> Vec<String> {
    let mut names = BTreeSet::new();
    let twice = guards
        .iter()
        .filter(|guard| !names.insert(guard.name.as_str()))
        .map(|guard| {
            format!(
                "two guards are named {:?}: give each its own name, which the log tells them apart by",
                guard.name
            )
        })
        .collect::<Vec<_>>();
    guards.iter().flat_map(Guard::faults).chain(twice).collect()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod script_tests;
