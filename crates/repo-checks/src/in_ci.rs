use std::collections::{BTreeMap, BTreeSet};

use crate::arguments::{self, Arguments};
use crate::ci::{self, Job, OPENS, RunsHere, Step, What};
use crate::commands::only_tells;
use crate::covered;
use crate::effects::{Command, Effect};
use crate::files::Files;
use crate::followed::{Followed, Follower};
use crate::judge::Index;
use crate::sources::{Entry, Runner};
use crate::tools::{self, Meaning};
use crate::wrappers::is_assignment;
use crate::{Kind, names, paths, shell};

const ONLY_A_SHELL_READS: &[&str] = &[
    "{", "then", "do", "else", "if", "elif", "while", "until", "!", "exec", "command", "time",
];
const MEAN_MORE_WITHOUT_QUOTES: &[char] = &[
    '*', '?', '[', ']', '{', '}', '~', '$', '`', '<', '>', '\\', '\n',
];
const PICK_PACKAGES: &[&str] = &["--filter", "-F", "--scope", "--projects", "--workspace"];
const DO_NOT_RUN_THE_CHECK: &[(&str, &[&str])] = &[
    (
        "pytest",
        &[
            "--collect-only",
            "--collectonly",
            "--co",
            "--fixtures",
            "--fixtures-per-test",
            "--markers",
            "--setup-only",
            "--setup-plan",
            "-V",
            "-h",
        ],
    ),
    ("mypy", &["-V", "-h"]),
    ("ruff check", &["--show-files", "--show-settings", "-h"]),
    ("go test", &["-list", "-c", "-n"]),
];
const ACTIONS_THAT_BRING_A_BUILD: &[&str] = &["actions/download-artifact", "actions/cache/restore"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InCi {
    pub command: String,
    pub step: Option<String>,
    pub job: String,
    pub file: String,
}

impl InCi {
    pub fn place(&self) -> String {
        let step = self.step.as_ref();
        let step = step.map_or_else(String::new, |name| format!("the step {name} of "));
        format!("{step}the job {} in {}", self.job, self.file)
    }
}

impl std::fmt::Display for InCi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "`{}` in {}", self.command, self.place())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taken {
    pub guess: String,
    pub guess_runs: String,
    pub from: InCi,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AsInCi {
    pub taken: Option<Taken>,
    pub otherwise: Vec<InCi>,
    pub without_checking: Vec<InCi>,
    pub builds_first: Vec<InCi>,
}

enum Does<'a> {
    Runs(&'a Followed),
    Uses(&'a str),
}

struct Event<'a> {
    job: usize,
    step: &'a Step,
    does: Does<'a>,
}

struct Part<'a> {
    event: usize,
    ran: &'a Followed,
    is_the_steps_own: bool,
    words: Vec<String>,
    tool: Option<String>,
}

struct Own {
    words: Vec<String>,
    directory: String,
    tool: Option<String>,
}

struct Otherwise {
    in_ci: InCi,
    can_be_taken: bool,
}

struct InTheWorkflows<'a> {
    scripts: &'a Index<'a>,
    jobs: &'a [Job],
    events: Vec<Event<'a>>,
    parts: Vec<Part<'a>>,
    by_script: BTreeMap<usize, Vec<usize>>,
    by_directory: BTreeMap<&'a str, Vec<usize>>,
}

fn meaning(words: &[String]) -> Option<(Meaning, String)> {
    let (first, rest) = words.split_first()?;
    let program = paths::unversioned(paths::file_name(first));
    let flags: Vec<&str> = rest
        .iter()
        .filter(|word| word.starts_with('-'))
        .map(|flag| flag.split('=').next().unwrap_or(flag))
        .collect();
    let given = Arguments::of(program, rest);
    tools::meaning(program, &given.positionals, &flags)
}

fn tool(words: &[String]) -> Option<String> {
    match meaning(words)? {
        (Meaning::Is(_), tool) => Some(tool),
        (Meaning::Acts(_), _) => None,
    }
}

fn acts(words: &[String]) -> bool {
    let is_told_to_act = words
        .get(1)
        .filter(|word| !word.contains(['/', '.']))
        .is_some_and(|word| names::act(word).is_some());
    is_told_to_act || matches!(meaning(words), Some((Meaning::Acts(_), _)))
}

fn does_not_run_the_check(part: &Part<'_>, tool_of_the_check: Option<&String>) -> bool {
    let Some(tool) = part.tool.as_ref().or(tool_of_the_check) else {
        return false;
    };
    let row = DO_NOT_RUN_THE_CHECK.iter().find(|(name, _)| name == tool);
    let Some((_, flags)) = row else {
        return false;
    };
    let set = settings(part.ran)
        .filter_map(|setting| setting.split_once('='))
        .flat_map(|(_, value)| value.split_whitespace());
    let mut given = part.words.iter().map(String::as_str).chain(set);
    given.any(|word| flags.contains(&word.split('=').next().unwrap_or(word)))
}

fn is_a_guess(entry: &Entry) -> bool {
    matches!(entry.runner, Runner::Python | Runner::Convention)
}

fn is_named_a_build(name: &str) -> Option<bool> {
    names::kind(name).map(|(kind, _)| kind == Kind::Build)
}

fn runs_for_packages_it_picks(ran: &Followed) -> bool {
    let picks = |word: &String| {
        let flag = word.split('=').next().unwrap_or(word);
        PICK_PACKAGES.contains(&flag)
    };
    ran.scripts.len() > 1 && ran.words.iter().any(picks)
}

fn add_unaltered<'a>(ran: &'a Followed, all: &mut Vec<&'a Followed>) {
    if runs_for_packages_it_picks(ran) {
        return;
    }
    all.push(ran);
    if !ran.has_more {
        for within in ran.within.iter().flatten() {
            add_unaltered(within, all);
        }
    }
}

fn settings(ran: &Followed) -> impl Iterator<Item = &String> {
    ran.around.iter().filter(|word| is_assignment(word))
}

fn as_typed(ran: &Followed) -> Option<String> {
    let starts_in_a_shell = ran
        .given
        .first()
        .is_none_or(|first| ONLY_A_SHELL_READS.contains(&first.as_str()));
    let words: Vec<&String> = settings(ran)
        .filter(|word| !ran.given.contains(word))
        .chain(&ran.given)
        .collect();
    let may_mean_more = words
        .iter()
        .any(|word| word.contains(MEAN_MORE_WITHOUT_QUOTES));
    if starts_in_a_shell || may_mean_more {
        return None;
    }
    let env = words.first().is_some_and(|first| is_assignment(first));
    let env = env.then(|| String::from("env"));
    let quoted = words.into_iter().map(|word| shell::quoted(word));
    Some(env.into_iter().chain(quoted).collect::<Vec<_>>().join(" "))
}

fn as_shown(word: &str) -> String {
    let around_expressions = ci::filled(word, |_| Some(String::from("_")));
    let needs_quotes = around_expressions.is_empty()
        || around_expressions.contains(|c: char| c.is_whitespace() || matches!(c, '\'' | '"'));
    if !needs_quotes {
        word.to_owned()
    } else if word.contains(['$', '`']) {
        format!("\"{}\"", word.replace('\\', r"\\").replace('"', r#"\""#))
    } else {
        shell::quoted(word)
    }
}

fn first_line(text: &str) -> String {
    match text.trim().split_once('\n') {
        Some((first, _)) => format!("{} …", first.trim_end()),
        None => text.trim().to_owned(),
    }
}

fn judges(words: &[String]) -> bool {
    let command = Command {
        words: words.to_vec(),
        calls: Vec::new(),
    };
    let effects = command.effects();
    ![Effect::Rewrites, Effect::KeepsRunning, Effect::Prints]
        .iter()
        .any(|effect| effects.contains(effect))
}

fn action(uses: &str) -> &str {
    uses.split('@').next().unwrap_or(uses)
}

fn add(to: &mut Vec<InCi>, found: InCi) {
    if to.iter().all(|other| other.command != found.command) {
        to.push(found);
    }
}

impl<'a> InTheWorkflows<'a> {
    fn of(scripts: &'a Index<'a>, jobs: &'a [Job]) -> InTheWorkflows<'a> {
        let mut found = InTheWorkflows {
            scripts,
            jobs,
            events: Vec::new(),
            parts: Vec::new(),
            by_script: BTreeMap::new(),
            by_directory: BTreeMap::new(),
        };
        for (at, job) in jobs.iter().enumerate() {
            for step in &job.steps {
                match &step.what {
                    What::Command { runs, .. } => {
                        for ran in &runs.followed {
                            found.add_parts_of(ran);
                            found.events.push(Event {
                                job: at,
                                step,
                                does: Does::Runs(ran),
                            });
                        }
                    }
                    What::Action { action } => found.events.push(Event {
                        job: at,
                        step,
                        does: Does::Uses(action),
                    }),
                }
            }
        }
        found
    }

    fn add_parts_of(&mut self, top: &'a Followed) {
        let mut unaltered = Vec::new();
        add_unaltered(top, &mut unaltered);
        for (nth, ran) in unaltered.into_iter().enumerate() {
            let words = arguments::without_redirections(&ran.words);
            if only_tells(&words) {
                continue;
            }
            let at = self.parts.len();
            for script in &ran.scripts {
                self.by_script.entry(*script).or_default().push(at);
            }
            if let Some(directory) = ran.directory.as_deref().filter(|_| ran.scripts.is_empty()) {
                self.by_directory.entry(directory).or_default().push(at);
            }
            self.parts.push(Part {
                event: self.events.len(),
                ran,
                is_the_steps_own: nth == 0,
                tool: tool(&words),
                words,
            });
        }
    }

    fn in_ci(&self, event: &Event<'_>, ran: Option<&Followed>) -> InCi {
        let command = match (&event.step.what, ran) {
            (What::Action { action }, _) => format!("uses {action}"),
            (What::Command { command, shell, .. }, _)
                if !shell.as_deref().is_none_or(ci::is_like_sh) =>
            {
                first_line(command)
            }
            (What::Command { command, runs, .. }, Some(ran)) => {
                let written = (!command.contains('\n')).then(|| command.clone());
                let is_one_of_several = command.contains(OPENS) && runs.followed.len() > 1;
                let typed = as_typed(ran);
                let command = if is_one_of_several {
                    written.or(typed)
                } else {
                    typed.or(written)
                };
                command.unwrap_or_else(|| {
                    let words: Vec<String> = ran.given.iter().map(|word| as_shown(word)).collect();
                    words.join(" ")
                })
            }
            (What::Command { command, .. }, None) => first_line(command),
        };
        let job = &self.jobs[event.job];
        InCi {
            command,
            step: event.step.name.clone(),
            job: job.name.clone(),
            file: job.file.clone(),
        }
    }

    fn is_a_build(&self, ran: &Followed) -> Option<bool> {
        let named = ran
            .scripts
            .iter()
            .find_map(|at| is_named_a_build(&self.scripts.entry(*at).declared.name));
        if named.is_some() {
            return named;
        }
        if !ran.kinds.is_empty() {
            return Some(ran.kinds.contains(&Kind::Build));
        }
        let within = ran.within.iter().flatten();
        within
            .filter_map(|ran| self.is_a_build(ran))
            .reduce(|one, other| one || other)
    }

    fn may_build(&self, ran: &Followed) -> bool {
        let is_a_check = ran
            .scripts
            .iter()
            .any(|at| names::says_it_checks(&self.scripts.entry(*at).declared.name));
        let words = arguments::without_redirections(&ran.words);
        let program = words.first().map_or("", |first| paths::file_name(first));
        !ran.only_sets_up
            && !ran.asserts
            && !is_a_check
            && !only_tells(&words)
            && !covered::RUN_NOTHING_OF_THE_REPOSITORY.contains(&program)
            && !acts(&words)
    }

    fn build_in(&self, event: &Event<'_>) -> Option<InCi> {
        let name = event.step.name.as_deref().unwrap_or_default();
        let says_it_builds = names::is_a_step_that_builds(name);
        match event.does {
            Does::Runs(ran) => {
                let is_a_build = self
                    .is_a_build(ran)
                    .unwrap_or_else(|| says_it_builds && self.may_build(ran));
                is_a_build.then(|| self.in_ci(event, Some(ran)))
            }
            Does::Uses(uses) => {
                let is_a_build = !covered::only_sets_up(uses)
                    && (says_it_builds || is_named_a_build(action(uses)) == Some(true));
                is_a_build.then(|| self.in_ci(event, None))
            }
        }
    }

    fn jobs_before(&self, job: usize) -> BTreeSet<usize> {
        let mut before = BTreeSet::new();
        let mut open = vec![job];
        while let Some(at) = open.pop() {
            let waits = &self.jobs[at];
            for (other, job) in self.jobs.iter().enumerate() {
                let is_beside = job.file == waits.file && job.called_from == waits.called_from;
                if is_beside && waits.needs.contains(&job.id) && before.insert(other) {
                    open.push(other);
                }
            }
        }
        before
    }

    fn builds_before(&self, event: usize) -> Vec<InCi> {
        let job = self.events[event].job;
        let earlier = || self.events[..event].iter().filter(|it| it.job == job);
        let brings_a_build = earlier().any(|event| {
            matches!(event.does, Does::Uses(uses)
                if ACTIONS_THAT_BRING_A_BUILD.contains(&action(uses)))
        });
        let mut builds = Vec::new();
        if brings_a_build {
            let jobs = self.jobs_before(job);
            let events = self.events.iter().filter(|it| jobs.contains(&it.job));
            events
                .filter_map(|event| self.build_in(event))
                .for_each(|build| add(&mut builds, build));
        }
        earlier()
            .filter_map(|event| self.build_in(event))
            .for_each(|build| add(&mut builds, build));
        builds
    }

    fn otherwise(&self, part: &Part<'_>) -> Otherwise {
        let event = &self.events[part.event];
        let in_ci = self.in_ci(event, Some(part.ran));
        let can_be_taken = as_typed(part.ran).as_ref() == Some(&in_ci.command)
            && part.ran.given_in == part.ran.directory
            && part.ran.fails_the_text
            && event.step.runs_here != RunsHere::No
            && judges(&part.words);
        Otherwise {
            in_ci,
            can_be_taken,
        }
    }
}

fn own(ran: &[Followed]) -> Option<Own> {
    let mut judging = ran.iter().filter(|ran| !ran.only_sets_up);
    let (one, None) = (judging.next()?, judging.next()) else {
        return None;
    };
    if !one.scripts.is_empty() || one.within.is_some() {
        return None;
    }
    let words = arguments::without_redirections(&one.words);
    Some(Own {
        tool: tool(&words),
        words,
        directory: one.directory.clone()?,
    })
}

#[derive(Default)]
struct Met {
    events: Vec<usize>,
    events_without_checking: Vec<usize>,
    is_run_as_written: bool,
    otherwise: Vec<Otherwise>,
    without_checking: Vec<InCi>,
}

impl Met {
    fn add(&mut self, workflows: &InTheWorkflows<'_>, part: &Part<'_>, own: Option<&Own>) {
        let found = workflows.otherwise(part);
        if does_not_run_the_check(part, own.and_then(|own| own.tool.as_ref())) {
            self.events_without_checking.push(part.event);
            add(&mut self.without_checking, found.in_ci);
            return;
        }
        self.events.push(part.event);
        let same = self
            .otherwise
            .iter_mut()
            .find(|other| other.in_ci.command == found.in_ci.command);
        match same {
            Some(same) => same.can_be_taken |= found.can_be_taken,
            None => self.otherwise.push(found),
        }
    }

    fn add_as_written(&mut self, part: &Part<'_>) {
        self.events.push(part.event);
        self.is_run_as_written = true;
    }

    fn builds_before(&self, workflows: &InTheWorkflows<'_>) -> Vec<InCi> {
        let events = if self.events.is_empty() {
            &self.events_without_checking
        } else {
            &self.events
        };
        let events: BTreeSet<usize> = events.iter().copied().collect();
        let mut each = events.iter().map(|at| workflows.builds_before(*at));
        let first = each.next().unwrap_or_default();
        if each.any(|builds| builds.is_empty()) {
            return Vec::new();
        }
        first
    }
}

struct Reader<'a> {
    workflows: &'a InTheWorkflows<'a>,
    owns: &'a [Option<Own>],
    declared: BTreeSet<(&'a str, &'a [String])>,
    guessed: BTreeSet<(&'a str, &'a [String])>,
}

impl<'a> Reader<'a> {
    fn of(workflows: &'a InTheWorkflows<'a>, owns: &'a [Option<Own>]) -> Reader<'a> {
        let (mut declared, mut guessed) = (BTreeSet::new(), BTreeSet::new());
        for (entry, own) in workflows.scripts.entries().iter().zip(owns) {
            if let Some(own) = own {
                let key = (own.directory.as_str(), own.words.as_slice());
                if is_a_guess(entry) {
                    guessed.insert(key);
                } else {
                    declared.insert(key);
                }
            }
        }
        Reader {
            workflows,
            owns,
            declared,
            guessed,
        }
    }

    fn is_the_only_guess_at(&self, tool: Option<&String>, directory: &str) -> bool {
        let entries = self.workflows.scripts.entries().iter().zip(self.owns);
        let alike = entries.filter(|(entry, own)| {
            is_a_guess(entry)
                && own
                    .as_ref()
                    .is_some_and(|own| own.tool.as_ref() == tool && own.directory == directory)
        });
        alike.count() == 1
    }

    fn read(&self, at: usize, builds_itself: bool) -> AsInCi {
        let entry = self.workflows.scripts.entry(at);
        let is_a_guess = is_a_guess(entry);
        let own = self.owns[at].as_ref();
        let mut met = Met::default();
        let mut meets = |part: &Part<'_>, is_as_written: bool| {
            if is_as_written {
                met.add_as_written(part);
            } else {
                met.add(self.workflows, part, own);
            }
        };
        let parts = |found: Option<&'a Vec<usize>>| {
            let parts = found.into_iter().flatten();
            parts.map(|part| &self.workflows.parts[*part])
        };
        for part in parts(self.workflows.by_script.get(&at)) {
            meets(part, !part.ran.has_more);
        }
        if let Some(own) = own {
            let directory = own.directory.as_str();
            for part in parts(self.workflows.by_directory.get(directory)) {
                if part.words == own.words {
                    meets(part, settings(part.ran).next().is_none());
                    continue;
                }
                let key = (directory, part.words.as_slice());
                let is_anothers =
                    self.guessed.contains(&key) || (!is_a_guess && self.declared.contains(&key));
                let is_the_same_tool = own.tool.is_some() && part.tool == own.tool;
                if is_the_same_tool && !is_anothers && (is_a_guess || part.is_the_steps_own) {
                    meets(part, false);
                }
            }
        }
        let mut otherwise = std::mem::take(&mut met.otherwise);
        if met.is_run_as_written {
            otherwise.clear();
        }
        let taken = match (own, otherwise.as_slice()) {
            (Some(own), [one])
                if is_a_guess
                    && one.can_be_taken
                    && self.is_the_only_guess_at(own.tool.as_ref(), &own.directory) =>
            {
                Some(Taken {
                    guess: entry.declared.command.clone(),
                    guess_runs: entry.declared.runs.join("\n"),
                    from: one.in_ci.clone(),
                })
            }
            _ => None,
        };
        if taken.is_some() {
            otherwise.clear();
        }
        let builds_first = if builds_itself {
            Vec::new()
        } else {
            met.builds_before(self.workflows)
        };
        AsInCi {
            taken,
            otherwise: otherwise.into_iter().map(|other| other.in_ci).collect(),
            without_checking: met.without_checking,
            builds_first,
        }
    }
}

pub fn read(scripts: &Index<'_>, files: &Files, jobs: &[Job]) -> Vec<AsInCi> {
    let entries = scripts.entries();
    let workflows = InTheWorkflows::of(scripts, jobs);
    if workflows.parts.is_empty() {
        return vec![AsInCi::default(); entries.len()];
    }
    let (owns, build_themselves): (Vec<Option<Own>>, Vec<bool>) = (0..entries.len())
        .map(|at| {
            let ran = Follower::new(scripts, files).run_by(at);
            let builds = is_named_a_build(&entries[at].declared.name) == Some(true)
                || ran
                    .iter()
                    .any(|ran| workflows.is_a_build(ran) == Some(true));
            (own(&ran), builds)
        })
        .unzip();
    let reader = Reader::of(&workflows, &owns);
    build_themselves
        .into_iter()
        .enumerate()
        .map(|(at, builds_itself)| reader.read(at, builds_itself))
        .collect()
}

pub fn take(entries: &mut [Entry], in_ci: &[AsInCi]) {
    for (entry, in_ci) in entries.iter_mut().zip(in_ci) {
        if let Some(taken) = &in_ci.taken {
            entry.declared.command.clone_from(&taken.from.command);
            entry.declared.runs = vec![taken.from.command.clone()];
        }
    }
}
