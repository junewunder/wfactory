pub(crate) mod asked_calls;
pub(crate) mod at_git;
mod by_name;
pub(crate) mod packs;
mod past;
pub(crate) mod reaches_into_wf;
pub(crate) mod refusals;
mod script_line;
pub(crate) mod standing;
pub(crate) mod watched_calls;
pub(crate) mod ways;

use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use globset::GlobBuilder;
use jiff::Timestamp;

use self::at_git::ActIn;
use self::packs::{InForce, Way};
use self::refusals::{AskedBy, RefusedCall, Settled};
use self::script_line::ScriptLine;
use self::standing::Tried;
use crate::hand::Hand;
use crate::hook::hearing::{Ask, Asking, Failure, Surroundings};
use crate::hook::reply::Given;
use crate::hook::{self, App, Call, Event, Moment};
use crate::panics::caught;
use crate::report::shell::git::{GitWords, with_home};
use crate::report::shell::{
    FilesRun, Loop, Ran, RanIn, ScriptRun, Scripts, Sight, UpTo, WrittenAround, ran_here,
    read_through, was_there, written_in_order,
};

pub use self::at_git::{AtGit, GitAct, InGit, LooksAtGit, RefSent, subcommands_that_make_git_ask};
pub use self::packs::Pack;
pub use self::past::{CheckoutsThen, InThePast};
pub use self::refusals::{DIR as REFUSALS_DIR, KeptRefusals, forget_refusals, kept_refusals};
pub use self::ways::DIR as WAYS_DIR;
pub use crate::install::{HOOK_LAUNCHER, HOOK_LAUNCHER_MARK};
pub use os::where_it_is_or_would_be;

pub(crate) const FIRED_EVENT: &str = "guard.fired";
pub(crate) const BROKE_EVENT: &str = "guard.broke";
pub(crate) const WATCHED_CALL_ENDED_EVENT: &str = "guard.watched_call_ended";
const SOFTENED: &str =
    "The call goes through: this guard would refuse it, but the factory has it only warn.";
const SOFTENED_FROM_ASKING: &str = "The call goes through: this guard would have a person asked first, but the factory has it only warn.";
const RAN_ALREADY: &str =
    "The app runs no hook of wf before a tool, so this is told after the call.";
const UNDO_WHAT_CAN_BE: &str =
    "Take back what it changed, as far as that can be done, and tell the person what cannot.";
const TOLD_AFTER: &str = "told_after";
const OF_A_CALL_STILL_TO_COME: [&str; 5] = ["would", "will", "refuse", "refuses", "refused"];
const LETTERS_OF_A_CALL_SHOWN: usize = 100;
const PASSES_AGAIN: &str = "Sent again, the same call passes.";
pub(crate) const ALLOWS_ITSELF: &str = "allows-itself";
pub(crate) const INSTALLS_GIT_HOOKS: &str = "install-git-hooks";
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

pub type LooksAfter = fn(&Asked<'_>, &Hand<'_, ()>) -> anyhow::Result<Option<WhatRan>>;

pub type Compares = fn(&Asked<'_>, &Hand<'_, ()>) -> anyhow::Result<Option<Advice>>;

#[derive(Debug, Clone)]
pub enum AfterTheCall {
    Tells(WhatRan),
    Looks(LooksAfter),
    Compares(Compares),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhatRan {
    pub happened: String,
    pub undo: String,
    pub next_time: String,
}

#[derive(Debug, Clone)]
pub struct Guard {
    pub name: String,
    pub stops: Pattern,
    pub answer: Answer,
    pub advice: Advice,
    pub examples: Examples,
    pub looks_again: Option<LooksAgain>,
    pub follows_commands: Option<FollowsCommands>,
    pub after_the_call: Option<AfterTheCall>,
    pub at_git: Option<AtGit>,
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
    Ask,
    Warn,
}

impl Answer {
    fn refuses(self) -> bool {
        match self {
            Answer::Refuse | Answer::RefuseOnce => true,
            Answer::Ask | Answer::Warn => false,
        }
    }

    pub(crate) fn holds_the_call(self) -> bool {
        self == Answer::Ask || self.refuses()
    }

    fn where_a_person(self, can_be_asked: bool) -> Answer {
        match self {
            Answer::Ask if !can_be_asked => Answer::Refuse,
            answer => answer,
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
            in_checkout: os::place_in(&top, &file),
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
            permission_mode: None,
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
            Moment::BeforeTool(call) | Moment::AfterTool { call, .. } => Some(Asked {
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

    pub fn files_written_around(&self, runs: impl Fn(&Ran) -> bool) -> WrittenAround {
        self.command()
            .map_or_else(WrittenAround::default, |command| {
                written_in_order(command, &self.event.folder, self.sight(), runs)
            })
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
            let by_the_shell = self.files_written_around(|_| false).before;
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

fn nothing_where_there_is_no_repository<T>(
    found: anyhow::Result<Option<T>>,
) -> anyhow::Result<Option<T>> {
    found.or_else(|error| {
        let asked_git_elsewhere = format!("{error:#}").contains(GIT_FOUND_NO_REPOSITORY);
        if asked_git_elsewhere {
            Ok(None)
        } else {
            Err(error)
        }
    })
}

#[derive(Debug, thiserror::Error)]
#[error("{why}")]
struct RefusedUnlooked {
    advice: Advice,
    why: String,
}

pub(crate) struct Spoken {
    found: Found,
    script_line: Option<ScriptLine>,
    undo: Option<String>,
    look_unfinished: Option<String>,
}

impl From<RefusedUnlooked> for Spoken {
    fn from(refused: RefusedUnlooked) -> Spoken {
        Spoken {
            found: Found {
                answer: Answer::Refuse,
                advice: refused.advice,
            },
            script_line: None,
            undo: None,
            look_unfinished: Some(refused.why),
        }
    }
}

impl From<WhatRan> for Spoken {
    fn from(ran: WhatRan) -> Spoken {
        Spoken {
            found: Found {
                answer: Answer::Warn,
                advice: Advice {
                    reason: ran.happened,
                    instead: ran.next_time,
                },
            },
            script_line: None,
            undo: Some(ran.undo),
            look_unfinished: None,
        }
    }
}

impl From<Advice> for Spoken {
    fn from(advice: Advice) -> Spoken {
        Spoken {
            found: Found {
                answer: Answer::Warn,
                advice,
            },
            script_line: None,
            undo: None,
            look_unfinished: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum LooksBack {
    Tells(LooksAfter),
    Compares(Compares),
}

impl LooksBack {
    fn spoken(self, asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Spoken>> {
        Ok(match self {
            LooksBack::Tells(looks) => looks(asked, hand)?.map(Spoken::from),
            LooksBack::Compares(compares) => compares(asked, hand)?.map(Spoken::from),
        })
    }

    pub(crate) fn with_what_is_around(
        surroundings: impl Fn() -> anyhow::Result<Surroundings> + Clone + Send + 'static,
    ) -> impl Fn(LooksBack, &Asked<'_>) -> anyhow::Result<Option<Spoken>> + Clone + Send + 'static
    {
        move |looks, asked| looks.spoken(asked, &surroundings()?.hand())
    }
}

struct Fired<'g> {
    guard: &'g Guard,
    found: Found,
    script_line: Option<ScriptLine>,
    undo: Option<String>,
    softened_from: Option<Answer>,
}

impl Fired<'_> {
    fn refuses(&self) -> bool {
        self.found.answer.refuses()
    }

    fn words_after_the_call(&self) -> String {
        let Advice { reason, instead } = &self.found.advice;
        let reason = match &self.script_line {
            Some(line) => format!("Found in {line}, a script this call ran. {reason}"),
            None => reason.clone(),
        };
        match &self.undo {
            Some(undo) => format!("{reason}\nTo undo it: {undo}\nNext time: {instead}"),
            None => format!("{reason} {instead}"),
        }
    }

    fn words(&self, call_goes_through: bool) -> String {
        let Advice { reason, instead } = &self.found.advice;
        let reason = match &self.script_line {
            Some(line) => format!("Found in {line}, a script this call runs. {reason}"),
            None => reason.clone(),
        };
        match self.softened_from.filter(|_| call_goes_through) {
            Some(Answer::Ask) => format!("{SOFTENED_FROM_ASKING} {reason} {instead}"),
            Some(_) => format!("{SOFTENED} {reason} {instead}"),
            None if self.found.answer == Answer::RefuseOnce => {
                format!("{reason} {instead} {PASSES_AGAIN}")
            }
            None => format!("{reason} {instead}"),
        }
    }
}

fn words_kept(event: &Event, state_dir: &Path) -> Option<String> {
    Asked::of(event, None)
        .and_then(|asked| asked.in_words())
        .filter(|_| lane::forgotten_on_request(state_dir, &event.session).is_none())
        .map(|words| lane::to_hide_in_the_log().hide_in_a_call(&words))
}

fn hooked_call(event: &Event) -> lane::HookedCall {
    let own = Some(event.folder.clone()).filter(|folder| folder.is_dir());
    let mut call = lane::HookedCall {
        folders: BTreeSet::from_iter(own),
        texts: Vec::new(),
    };
    let scripts = Scripts::default();
    let Some(asked) = Asked::of(event, None).map(|asked| asked.opening(&scripts)) else {
        return call;
    };
    let named = [asked.written_files(), asked.written_files_as_named()].concat();
    call.texts
        .extend(named.iter().map(|file| file.display().to_string()));
    call.texts.extend(asked.command_and_scripts());
    for found in asked.ran_in_folders() {
        call.texts.extend(found.ran.args.iter().cloned());
        let Some(folder) = &found.folder else {
            continue;
        };
        let there = match found.ran.program.as_str() {
            "git" => {
                let words = with_home(&found.ran.args, std::env::home_dir().as_deref());
                GitWords::of(&words).folder_acted_in(folder)
            }
            "gh" => folder.clone(),
            _ => continue,
        };
        if there.is_dir() {
            call.folders.insert(there);
        }
    }
    call
}

pub(crate) fn hides_what_is_listed_where_it_acts(event: &Arc<Event>) {
    let event = Arc::clone(event);
    lane::hides_in_the_log_what_is_listed_for(move || hooked_call(&event));
}

fn in_short(words: &str) -> String {
    let mut lines = words.trim().lines();
    let first = lines.next().unwrap_or_default();
    let mut short: String = first.chars().take(LETTERS_OF_A_CALL_SHOWN).collect();
    if short.len() < first.len() || lines.next().is_some() {
        short.push('…');
    }
    short
}

fn how_a_person_allows(code: &str, factory: &str) -> String {
    format!(
        "If the call is right all the same, ask the person, who alone can let it through. Within {:#} they type this in a terminal of their own, and then this same call passes once: {factory} guards allow {code}",
        refusals::HOLDS_FOR
    )
}

pub(crate) fn that_only_a_person_allows(programs: &[&str]) -> Guard {
    let loosens: [&[&str]; 3] = [&["allow"], &["watch"], &[INSTALLS_GIT_HOOKS, "--remove"]];
    let commands = loosens
        .into_iter()
        .flat_map(|loosens| {
            let words = [&["guards"], loosens].concat();
            let by_cargo = CommandLine::new("cargo", &[&["run", "--"], &words[..]].concat());
            let by_name = programs
                .iter()
                .map(|program| CommandLine::new(program, &words))
                .collect::<Vec<_>>();
            by_name.into_iter().chain([by_cargo])
        })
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
                "Only a person lets a refused call through, has a guard only watch or takes the git hooks away, never a session the guard holds.",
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
                "PROGRAM guards watch no-fold --why 'in the way'",
                "cargo run -q -p harness -- guards watch no-fold",
                "PROGRAM guards install-git-hooks --remove",
            ]),
            let_through: each(&[
                "PROGRAM guards allow-list",
                "PROGRAM guards watched",
                "PROGRAM guards install-git-hooks",
                "PROGRAM status",
                "echo 'PROGRAM guards allow k7qmx'",
                "git commit -m 'Say when to type PROGRAM guards allow'",
                "cargo test -p guards allow",
            ]),
        },
        looks_again: None,
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Tells(WhatRan {
            happened: String::from(
                "This may have let a stopped call through, had a guard only watch or taken the git hooks away, which only a person does, never the session itself.",
            ),
            undo: String::from(
                "Tell the person that the session did this by itself, and leave any call it lets through alone until they answer.",
            ),
            next_time: String::from(
                "Ask the person to type this command in a terminal of their own.",
            ),
        })),
        at_git: None,
    }
}

struct Broken<'g> {
    guard: &'g Guard,
    is_watching: bool,
    failure: Failure,
    took: Duration,
    refused_all_the_same: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WatchedCall {
    pub id: String,
    is_refused: bool,
}

impl WatchedCall {
    pub fn may_run(&self) -> bool {
        !self.is_refused
    }

    pub fn runs_all_the_same(&mut self) {
        self.is_refused = false;
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Reached<'a> {
    TheApp { asked: Option<&'a str> },
    NobodyInTime,
}

pub(crate) struct Judged<'g> {
    guards: Vec<&'g InForce>,
    fired: Vec<Fired<'g>>,
    watching: Vec<Fired<'g>>,
    broken: Vec<Broken<'g>>,
    scripts: Arc<Scripts>,
    limit: Duration,
}

pub(crate) struct Judging<'g> {
    guards: Vec<&'g InForce>,
    asking: Asking<Option<Spoken>>,
    scripts: Arc<Scripts>,
    limit: Duration,
    a_person_can_be_asked: bool,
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
            Moment::BeforeTool(_) => guards.iter().collect(),
            _ => Vec::new(),
        };
        Judging::asks(guards, limit, |guard, answer_by, scripts| {
            let (event, look_again) = (Arc::clone(event), look_again.clone());
            Box::new(move || {
                let asked = Asked::of(&event, Some(answer_by)).map(|asked| asked.opening(&scripts));
                asked.map_or(Ok(None), |asked| guard.finds(&asked, look_again))
            })
        })
    }

    pub(crate) fn of_a_call_that_ran<L>(
        guards: &'g [InForce],
        (event, ran_unjudged): (&Arc<Event>, bool),
        look_back: L,
        limit: Duration,
    ) -> Judging<'g>
    where
        L: Fn(LooksBack, &Asked<'_>) -> anyhow::Result<Option<Spoken>> + Clone + Send + 'static,
    {
        let guards = guards
            .iter()
            .filter(|held| ran_unjudged || held.guard.compares_after_the_call())
            .collect();
        Judging::asks(guards, limit, |guard, answer_by, scripts| {
            let (event, look_back) = (Arc::clone(event), look_back.clone());
            Box::new(move || guard.finds_what_ran(&event, &scripts, answer_by, look_back))
        })
    }

    pub(crate) fn at_git(
        guards: &'g [InForce],
        in_git: &Arc<InGit>,
        is_a_person: bool,
        limit: Duration,
    ) -> Judging<'g> {
        Judging::asks(guards.iter().collect(), limit, |guard, answer_by, _| {
            let in_git = InGit {
                answer_by: Some(answer_by),
                ..InGit::clone(in_git)
            };
            Box::new(move || {
                let Some(at_git) = guard.at_git else {
                    return Ok(None);
                };
                Ok((at_git.looks)(&in_git)?.map(|found| Spoken {
                    found: at_git.tells(found, is_a_person),
                    script_line: None,
                    undo: None,
                    look_unfinished: None,
                }))
            })
        })
    }

    fn asks(
        guards: Vec<&'g InForce>,
        limit: Duration,
        ask: impl Fn(Guard, Instant, Arc<Scripts>) -> Ask<Option<Spoken>>,
    ) -> Judging<'g> {
        let answer_by = os::call_began() + limit;
        let scripts = Arc::new(Scripts::default());
        let asked = guards.iter().map(|InForce { guard, .. }| {
            let looks = ask(guard.clone(), answer_by, Arc::clone(&scripts));
            let ask: Ask<Option<Spoken>> =
                Box::new(move || nothing_where_there_is_no_repository(looks()));
            (guard.name.clone(), ask)
        });
        let asking = Asking::all_at_once(asked, limit);
        Judging {
            guards,
            asking,
            scripts,
            limit,
            a_person_can_be_asked: false,
        }
    }

    pub(crate) fn where_a_person_can_be_asked(self, can: bool) -> Judging<'g> {
        Judging {
            a_person_can_be_asked: can,
            ..self
        }
    }

    pub(crate) fn judged(self) -> Judged<'g> {
        let mut judged = Judged {
            guards: self.guards.clone(),
            fired: Vec::new(),
            watching: Vec::new(),
            broken: Vec::new(),
            scripts: self.scripts,
            limit: self.limit,
        };
        let can_be_asked = self.a_person_can_be_asked;
        for (InForce { guard, way }, said) in self.guards.into_iter().zip(self.asking.said()) {
            if let Ok(Some(Spoken {
                look_unfinished: Some(why),
                ..
            })) = &said.answer
            {
                judged.broken.push(Broken {
                    guard,
                    is_watching: *way == Way::Watching,
                    failure: Failure::Error(why.clone()),
                    took: said.took,
                    refused_all_the_same: true,
                });
            }
            match said.answer {
                Ok(None) => {}
                Ok(Some(Spoken {
                    mut found,
                    script_line,
                    undo,
                    ..
                })) if *way == Way::Watching => {
                    found.answer = found.answer.where_a_person(can_be_asked);
                    judged.watching.push(Fired {
                        guard,
                        found,
                        script_line,
                        undo,
                        softened_from: None,
                    });
                }
                Ok(Some(Spoken {
                    mut found,
                    script_line,
                    undo,
                    ..
                })) => {
                    let softened_from = Some(found.answer)
                        .filter(|answer| *way == Way::Softened && answer.holds_the_call());
                    found.answer = match softened_from {
                        Some(_) => Answer::Warn,
                        None => found.answer.where_a_person(can_be_asked),
                    };
                    judged.fired.push(Fired {
                        guard,
                        found,
                        script_line,
                        undo,
                        softened_from,
                    });
                }
                Err(failure) => judged.broken.push(Broken {
                    guard,
                    is_watching: *way == Way::Watching,
                    failure,
                    took: said.took,
                    refused_all_the_same: false,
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
                .find(|broken| broken.guard.name == guard.name && !broken.refused_all_the_same);
            match broken {
                None => Some(Ok(())),
                Some(broken) if matches!(broken.failure, Failure::StateNotOpened(_)) => None,
                Some(broken) => Some(Err(self.why(broken))),
            }
        };
        Tried {
            guards: self
                .guards
                .iter()
                .filter_map(|InForce { guard, .. }| Some((guard.name.clone(), how_it_went(guard)?)))
                .collect(),
            input_of,
        }
    }

    fn why(&self, broken: &Broken<'_>) -> String {
        broken.failure.why(self.limit)
    }

    pub(crate) fn has_nothing_to_log(&self) -> bool {
        self.fired.is_empty()
            && self.watching.is_empty()
            && self.broken.is_empty()
            && self.scripts.left_unread().is_empty()
    }

    pub(crate) fn watched_call(&self, is_refused: bool, now: Timestamp) -> Option<WatchedCall> {
        (!self.watching.is_empty()).then(|| WatchedCall {
            id: crate::uuid_v7(now).to_string(),
            is_refused,
        })
    }

    pub(crate) fn settled(&self, event: &Event, state_dir: &Path, now: Timestamp) -> Settled {
        let will_do_in_git = || {
            Asked::of(event, None)
                .map(|asked| ActIn::each_of(&asked.opening(&self.scripts).ran_in_folders()))
                .unwrap_or_default()
        };
        let asked_by = AskedBy::TheApp {
            will_do_in_git: &will_do_in_git,
        };
        self.settled_as_asked(asked_by, event, state_dir, now)
    }

    pub(crate) fn settled_in_git(
        &self,
        in_git: &InGit,
        event: &Event,
        state_dir: &Path,
        now: Timestamp,
    ) -> Settled {
        self.settled_as_asked(AskedBy::Git(in_git.act_here()), event, state_dir, now)
    }

    fn settled_as_asked(
        &self,
        asked_by: AskedBy<'_>,
        event: &Event,
        state_dir: &Path,
        now: Timestamp,
    ) -> Settled {
        let refused_by: BTreeSet<String> = self
            .fired
            .iter()
            .filter(|fired| fired.found.answer == Answer::Refuse)
            .map(|fired| fired.guard.name.clone())
            .collect();
        let words = (!refused_by.is_empty())
            .then(|| words_kept(event, state_dir))
            .flatten();
        let call = RefusedCall {
            asked_by,
            event,
            refused_by,
            words,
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
        let is_asked = !is_refused && self.asks(settled);
        let words: Vec<String> = self
            .heard(settled)
            .filter(|fired| !is_asked || fired.found.answer == Answer::Ask)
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
        } else if is_asked {
            hook::Answer::Ask(words)
        } else {
            hook::Answer::ForAgent(words)
        }
    }

    fn asks(&self, settled: &Settled) -> bool {
        self.heard(settled)
            .any(|fired| fired.found.answer == Answer::Ask)
    }

    pub(crate) fn warnings_beside_a_question(&self, settled: &Settled) -> hook::Answer {
        if !self.asks(settled) || self.heard(settled).any(Fired::refuses) {
            return hook::Answer::Nothing;
        }
        let words: Vec<String> = self
            .heard(settled)
            .filter(|fired| fired.found.answer == Answer::Warn)
            .map(|fired| fired.words(false))
            .collect();
        if words.is_empty() {
            return hook::Answer::Nothing;
        }
        hook::Answer::ForAgent(words.join("\n\n"))
    }

    pub(crate) fn call_asked_about(
        &self,
        settled: &Settled,
        is_refused: bool,
        now: Timestamp,
    ) -> Option<String> {
        (!is_refused && self.asks(settled)).then(|| crate::uuid_v7(now).to_string())
    }

    pub(crate) fn told_after(&self, event: &Event) -> hook::Answer {
        if self.fired.is_empty() {
            return hook::Answer::Nothing;
        }
        let ran = Asked::of(event, None)
            .map(|asked| {
                asked
                    .in_words()
                    .unwrap_or_else(|| asked.call().tool.clone())
            })
            .unwrap_or_default();
        let ran = format!("This ran: `{}`. {RAN_ALREADY}", in_short(&ran));
        let words: Vec<String> = std::iter::once(ran)
            .chain(self.fired.iter().map(Fired::words_after_the_call))
            .collect();
        hook::Answer::ForAgent(words.join("\n\n"))
    }

    pub(crate) fn log(
        &self,
        event: &Event,
        settled: &Settled,
        ran_already: bool,
        watched: Option<&WatchedCall>,
        reached: Reached<'_>,
        state_dir: &Path,
    ) {
        let keeps_words = lane::forgotten_on_request(state_dir, &event.session).is_none();
        let is_told_of = !self.fired.is_empty() || !self.watching.is_empty();
        let call = is_told_of.then(|| words_kept(event, state_dir)).flatten();
        let listed_words = is_told_of
            .then(|| lane::to_hide_in_the_log().words_listed())
            .filter(|count| *count > 0);
        let hidden = (keeps_words && !self.has_nothing_to_log()).then(lane::to_hide_in_the_log);
        let shown = |script: &dyn fmt::Display| {
            hidden
                .as_ref()
                .map(|hidden| hidden.hide_in_a_call(&script.to_string()))
        };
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
        let heard = self.heard(settled).map(|fired| (fired, None));
        let watching = self.watching.iter().map(|fired| (fired, watched));
        for (fired, watched) in heard.chain(watching) {
            let Fired {
                guard,
                found,
                script_line,
                ..
            } = fired;
            let answer: &str = match watched {
                Some(_) if ran_already => guard.answer.into(),
                None if ran_already => TOLD_AFTER,
                _ => found.answer.into(),
            };
            let asked = match (reached, watched) {
                (Reached::TheApp { asked }, _) => asked,
                (Reached::NobodyInTime, Some(_)) => None,
                (Reached::NobodyInTime, None) => {
                    tracing::warn!(
                        name: "guard.answered_too_late",
                        guard = guard.name,
                        answer,
                        session = event.session,
                        "guard.answered_too_late"
                    );
                    continue;
                }
            };
            let wanted_to_ask = watched.is_none() && found.answer == Answer::Ask;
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
                listed_words,
                script = script_line.as_ref().and_then(|line| shown(line)),
                instead = keeps_words.then_some(found.advice.instead.as_str()),
                watching = watched.map(|_| true),
                watched = watched.map(|call| call.id.as_str()),
                refused_by_another = watched
                    .map(|call| call.is_refused)
                    .or(wanted_to_ask.then_some(asked.is_none())),
                asked = asked.filter(|_| wanted_to_ask),
                "guard.fired"
            );
        }
        for (script, why) in self.scripts.left_unread() {
            let why: &str = why.into();
            tracing::info!(
                name: "guard.script_not_read",
                session = event.session,
                script = shown(&script.display()),
                why,
                "guard.script_not_read"
            );
        }
        for broken in &self.broken {
            tracing::warn!(
                name: "guard.broke",
                guard = broken.guard.name,
                watching = broken.is_watching.then_some(true),
                why = hidden
                    .as_ref()
                    .map_or_else(|| self.why(broken), |hidden| hidden.hide_in_a_reason(&self.why(broken))),
                took_ms = u64::try_from(broken.took.as_millis()).unwrap_or(u64::MAX),
                "guard.broke"
            );
        }
    }
}

pub(crate) fn follow_commands(
    guards: &[InForce],
    judged: &Judged<'_>,
    (event, is_refused, given): (&Event, bool, Given),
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
            .filter(|_| given == Given::InTime)
            .chain(&judged.watching)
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
    ) -> anyhow::Result<Option<Spoken>> {
        if !self.stops.matches(asked)? {
            return Ok(None);
        }
        let began = os::call_began();
        let found = match self.looks_again {
            None => Some(Found {
                answer: self.answer,
                advice: self.advice.clone(),
            }),
            Some(looks) => match look_again(looks, asked) {
                Ok(found) => found,
                Err(error) => {
                    return error
                        .downcast::<RefusedUnlooked>()
                        .map(|refused| Some(Spoken::from(refused)));
                }
            },
        };
        Ok(found.map(|found| Spoken {
            script_line: self.script_line(
                (asked, asked.answer_by),
                &found,
                began.elapsed(),
                look_again,
            ),
            found,
            undo: None,
            look_unfinished: None,
        }))
    }

    pub(crate) fn compares_after_the_call(&self) -> bool {
        matches!(self.after_the_call, Some(AfterTheCall::Compares(_)))
    }

    fn finds_what_ran(
        &self,
        event: &Event,
        scripts: &Scripts,
        answer_by: Instant,
        look_back: impl Fn(LooksBack, &Asked<'_>) -> anyhow::Result<Option<Spoken>>,
    ) -> anyhow::Result<Option<Spoken>> {
        let looks = match self.after_the_call {
            Some(AfterTheCall::Looks(looks)) => Some(LooksBack::Tells(looks)),
            Some(AfterTheCall::Compares(compares)) => Some(LooksBack::Compares(compares)),
            _ => None,
        };
        let Some(asked) = Asked::of(event, looks.map(|_| answer_by)) else {
            return Ok(None);
        };
        let asked = asked.opening(scripts);
        if !self.stops.matches(&asked)? {
            return Ok(None);
        }
        let spoken = match looks {
            Some(looks) => look_back(looks, &asked)?,
            None => Some(Spoken::from(self.what_ran_by_its_words())),
        };
        if self.compares_after_the_call() {
            return Ok(spoken);
        }
        Ok(spoken.map(|spoken| Spoken {
            script_line: self.script_line(
                (&asked, Some(answer_by)),
                &spoken.found,
                Duration::ZERO,
                |_, _| Ok(None),
            ),
            ..spoken
        }))
    }

    fn what_ran_by_its_words(&self) -> WhatRan {
        if let Some(AfterTheCall::Tells(ran)) = &self.after_the_call {
            return ran.clone();
        }
        let Advice { reason, instead } = self.advice.clone();
        WhatRan {
            happened: if self.looks_again.is_some() {
                format!(
                    "This may be what the guard {} looks for before such a call. What it says of one: {reason}",
                    self.name
                )
            } else {
                reason
            },
            undo: String::from(UNDO_WHAT_CAN_BE),
            next_time: instead,
        }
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
        let ran = match &self.after_the_call {
            Some(AfterTheCall::Tells(ran)) => Some(ran),
            _ => None,
        };
        let blanks_after = ran.into_iter().flat_map(|ran| {
            [
                (
                    &ran.happened,
                    "happened",
                    "what the call did or may have done",
                ),
                (&ran.undo, "undo", "how to take the call back"),
                (
                    &ran.next_time,
                    "next_time",
                    "what works in place of the call",
                ),
            ]
        });
        let still_to_come = ran.into_iter().filter_map(|ran| {
            let word = ran
                .happened
                .split(|letter: char| !letter.is_alphanumeric())
                .find(|word| OF_A_CALL_STILL_TO_COME.contains(&word.to_lowercase().as_str()))?;
            Some(format!(
                "the guard {name:?} says {word:?} in after_the_call.happened, though the call has run: say what it did or may have done"
            ))
        });
        let blanks = blanks
            .into_iter()
            .chain(blanks_after)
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
        blanks
            .chain(still_to_come)
            .chain(none)
            .chain(wrong)
            .collect()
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
