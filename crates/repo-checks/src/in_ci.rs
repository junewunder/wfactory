use std::collections::{BTreeMap, BTreeSet};

use crate::arguments::{self, Arguments};
use crate::ci::{Job, OPENS, RunsHere, Step, What};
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

fn tool(words: &[String]) -> Option<String> {
    let (first, rest) = words.split_first()?;
    let program = paths::unversioned(paths::file_name(first));
    let flags: Vec<&str> = rest
        .iter()
        .filter(|word| word.starts_with('-'))
        .map(|flag| flag.split('=').next().unwrap_or(flag))
        .collect();
    let given = Arguments::of(program, rest);
    match tools::meaning(program, &given.positionals, &flags)? {
        (Meaning::Is(_), tool) => Some(tool),
        (Meaning::Acts(_), _) => None,
    }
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
            (What::Command { command, runs, .. }, Some(ran)) => {
                let written = (!command.contains('\n')).then(|| command.clone());
                let is_one_of_several = command.contains(OPENS) && runs.followed.len() > 1;
                let typed = as_typed(ran);
                let command = if is_one_of_several {
                    written.or(typed)
                } else {
                    typed.or(written)
                };
                command.unwrap_or_else(|| ran.given.join(" "))
            }
            (What::Command { command, .. }, None) => command.clone(),
        };
        let job = &self.jobs[event.job];
        InCi {
            command,
            step: event.step.name.clone(),
            job: job.name.clone(),
            file: job.file.clone(),
        }
    }

    fn builds(&self, ran: &Followed) -> bool {
        let named = ran
            .scripts
            .iter()
            .find_map(|at| is_named_a_build(&self.scripts.entry(*at).declared.name));
        if let Some(is_a_build) = named {
            return is_a_build;
        }
        if !ran.kinds.is_empty() {
            return ran.kinds.contains(&Kind::Build);
        }
        ran.within.iter().flatten().any(|ran| self.builds(ran))
    }

    fn build_in(&self, event: &Event<'_>) -> Option<InCi> {
        match event.does {
            Does::Runs(ran) => self.builds(ran).then(|| self.in_ci(event, Some(ran))),
            Does::Uses(uses) => {
                let name = event.step.name.as_deref().unwrap_or_default();
                let is_a_build = !covered::only_sets_up(uses)
                    && [name, action(uses)]
                        .iter()
                        .any(|name| is_named_a_build(name) == Some(true));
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
        let mut is_run_as_written = false;
        let mut events = Vec::new();
        let mut otherwise: Vec<Otherwise> = Vec::new();
        let mut meets = |part: &Part<'_>, is_as_written: bool| {
            events.push(part.event);
            if is_as_written {
                is_run_as_written = true;
                return;
            }
            let found = self.workflows.otherwise(part);
            let same = otherwise
                .iter_mut()
                .find(|other| other.in_ci.command == found.in_ci.command);
            match same {
                Some(same) => same.can_be_taken |= found.can_be_taken,
                None => otherwise.push(found),
            }
        };
        let parts = |found: Option<&'a Vec<usize>>| {
            let parts = found.into_iter().flatten();
            parts.map(|part| &self.workflows.parts[*part])
        };
        for part in parts(self.workflows.by_script.get(&at)) {
            meets(part, !part.ran.has_more);
        }
        let own = self.owns[at].as_ref();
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
        if is_run_as_written {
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
        let mut builds_first = Vec::new();
        if !builds_itself {
            events.sort_unstable();
            events.dedup();
            let mut each = events.iter().map(|at| self.workflows.builds_before(*at));
            builds_first = each.next().unwrap_or_default();
            if each.any(|builds| builds.is_empty()) {
                builds_first.clear();
            }
        }
        AsInCi {
            taken,
            otherwise: otherwise.into_iter().map(|other| other.in_ci).collect(),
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
                || ran.iter().any(|ran| workflows.builds(ran));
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
