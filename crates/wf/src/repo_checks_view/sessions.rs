use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use jiff::Timestamp;
use repo_checks::{Listing, Script, What};
use serde::Serialize;

use crate::instructions_needed::past::Ran;
use crate::report::checkout::folders_of;
use crate::report::shell::{self, PublicShell, Variables};
use crate::report::{BASH_TOOL, kept_transcripts};

const FREQUENT: usize = 5;

#[derive(Serialize)]
pub(super) struct Usage {
    pub sessions: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unplaced_sessions: Option<usize>,
    pub last_run: Option<Timestamp>,
}

#[derive(Serialize)]
pub(super) struct Undocumented {
    pub command: String,
    #[serde(flatten)]
    pub usage: Usage,
}

#[derive(Default, Clone)]
struct Seen {
    sessions: BTreeMap<usize, Option<Timestamp>>,
}

impl Seen {
    fn record(&mut self, session: usize, at: Option<Timestamp>) {
        let last = self.sessions.entry(session).or_default();
        *last = (*last).max(at);
    }

    fn merge(&mut self, other: &Self) {
        for (&session, &at) in &other.sessions {
            self.record(session, at);
        }
    }

    fn frequent(&self) -> bool {
        self.sessions.len() >= FREQUENT
    }

    fn usage(&self) -> Usage {
        Usage {
            sessions: self.sessions.len(),
            last_run: self.sessions.values().copied().flatten().max(),
            unplaced_sessions: None,
        }
    }
}

#[derive(Default)]
struct Places {
    by_directory: BTreeMap<PathBuf, Seen>,
    unplaced: BTreeSet<usize>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Located {
    public: String,
    words: Vec<String>,
}

#[derive(Default)]
struct Other {
    by_file: BTreeMap<Located, Seen>,
    unplaced: BTreeMap<String, Seen>,
}

impl Other {
    fn runs(&mut self, ran: Ran, shell: &PublicShell, shown: shell::PublicCommand) -> &mut Seen {
        if shown.paths.is_empty() {
            return self.unplaced.entry(shown.text).or_default();
        }
        let words = std::iter::once(ran.program)
            .chain(ran.args)
            .map(|word| {
                shell
                    .path_inside(&word)
                    .filter(|path| shown.paths.contains(path))
                    .unwrap_or(word)
            })
            .collect();
        let command = Located {
            public: shown.text,
            words,
        };
        self.by_file.entry(command).or_default()
    }

    fn count_files<'a>(&'a self, totals: &mut BTreeMap<&'a Located, Seen>) {
        for (command, runs) in &self.by_file {
            let total = totals.entry(command).or_default();
            total.merge(runs);
            if self.by_file.len() == 1 {
                for seen in self.unplaced.values() {
                    total.merge(seen);
                }
            }
        }
    }

    fn unnamed(&self, typed: &str, totals: &BTreeMap<&Located, Seen>) -> Option<(String, Seen)> {
        if self.by_file.len() == 1 {
            return None;
        }
        if self.by_file.is_empty() && self.unplaced.len() == 1 {
            let (command, runs) = self.unplaced.first_key_value()?;
            return runs.frequent().then(|| (command.clone(), runs.clone()));
        }
        let mut runs = Seen::default();
        for seen in self.unplaced.values() {
            runs.merge(seen);
        }
        let frequent_file = self
            .by_file
            .keys()
            .any(|command| totals.get(command).is_some_and(Seen::frequent));
        if !runs.frequent() && !frequent_file {
            for seen in self.by_file.values() {
                runs.merge(seen);
            }
        }
        runs.frequent()
            .then(|| (PublicShell::starting_anywhere(None).command(typed), runs))
    }
}

fn resolved(path: PathBuf) -> PathBuf {
    path.canonicalize().unwrap_or(path)
}

#[derive(Default)]
struct Repository {
    top: PathBuf,
    worktrees: Vec<PathBuf>,
    files: Arc<BTreeSet<String>>,
}

impl Repository {
    fn place<'a>(&self, folder: &'a Path) -> Option<(&Path, &'a Path)> {
        self.worktrees.iter().find_map(|top| {
            let directory = folder.strip_prefix(top).ok()?;
            Some((top.as_path(), directory))
        })
    }

    fn listed(&self, script: &Script) -> impl Iterator<Item = (Ran, PathBuf)> {
        let directory = shell::normal(Path::new(&script.directory));
        commands(&script.command, &self.top.join(&directory)).map(move |(ran, folder)| {
            let folder = folder.map(resolved);
            let relative = folder
                .as_deref()
                .and_then(|path| self.place(path))
                .map_or(directory.as_path(), |(_, dir)| dir);
            (ran, relative.to_owned())
        })
    }
}

#[derive(Default)]
pub(super) struct History {
    pub sessions: usize,
    repository: Repository,
    listed: BTreeMap<Ran, Places>,
    others: BTreeMap<String, Other>,
}

fn commands(text: &str, start: &Path) -> impl Iterator<Item = (Ran, Option<PathBuf>)> + use<> {
    let mut variables = Variables::new();
    if let Ok(home) = std::env::var("HOME") {
        variables.insert(String::from("HOME"), home);
    }
    shell::placed(&shell::pipelines(text), start, variables)
        .into_iter()
        .filter_map(|placed| {
            let mut words = placed.words.into_iter();
            let program = words.next()?;
            if matches!(program.as_str(), "cd" | "pushd" | "popd") {
                return None;
            }
            Some((Ran::of(program, words.collect()), placed.folder))
        })
}

impl History {
    pub fn read(
        listing: &Listing,
        files: BTreeSet<String>,
        unlisted: &[String],
        state_dir: Option<&Path>,
    ) -> anyhow::Result<Self> {
        let mut history = Self::default();
        let Some(projects) = lane::default_projects_dir() else {
            return Ok(history);
        };
        let checkout = folders_of(Path::new(&listing.top), state_dir, &projects)?;
        if checkout.read.is_empty() {
            return Ok(history);
        }
        let mut worktrees: Vec<_> = checkout
            .read
            .iter()
            .map(|read| &read.worktree)
            .chain(&checkout.worktrees_without_transcripts)
            .chain(&checkout.worktrees_in_the_state_dir)
            .map(PathBuf::from)
            .map(resolved)
            .collect();
        worktrees.sort_by_key(|tree| Reverse(tree.components().count()));
        history.repository = Repository {
            top: PathBuf::from(&listing.top),
            worktrees,
            files: Arc::new(files),
        };
        history.index(listing, unlisted);
        let mut sessions = BTreeMap::new();
        for read in checkout.read {
            let top = Path::new(&read.worktree);
            for file in kept_transcripts(&[PathBuf::from(read.folder)], None)? {
                let next = sessions.len();
                let session = *sessions.entry(file.session()).or_insert(next);
                for call in file.kept.calls {
                    history.observe(&call, top, session);
                }
            }
        }
        history.sessions = sessions.len();
        Ok(history)
    }

    fn index(&mut self, listing: &Listing, unlisted: &[String]) {
        for text in unlisted {
            self.documented(text);
        }
        let scripts = listing
            .checks
            .iter()
            .map(|check| &check.script)
            .chain(listing.not_checks.iter().map(|other| &other.script));
        for script in scripts {
            for (ran, directory) in self.repository.listed(script) {
                self.listed
                    .entry(ran)
                    .or_default()
                    .by_directory
                    .entry(directory)
                    .or_default();
            }
            for text in script
                .runs
                .iter()
                .chain(script.guides.iter().map(|said| &said.command))
            {
                self.documented(text);
            }
        }
        for step in listing.ci.iter().flat_map(|job| &job.steps) {
            if let What::Command { command, .. } = &step.what {
                self.documented(command);
            }
        }
    }

    fn observe(&mut self, call: &lane::KeptCall, top: &Path, session: usize) {
        if call.call.name != BASH_TOOL || !call.call.refusals.is_empty() {
            return;
        }
        let start = call.cwd.as_deref().unwrap_or(top);
        for (ran, folder) in commands(&call.call.input, start) {
            let folder = folder.map(resolved);
            let place = match folder.as_deref() {
                Some(folder) => {
                    let Some(place) = self.repository.place(folder) else {
                        continue;
                    };
                    Some(place)
                }
                None => None,
            };
            if let Some(places) = self.listed.get_mut(&ran) {
                let directory = place.map(|(_, directory)| directory);
                places.record(directory, session, call.at);
            } else {
                let mut shell = match place {
                    Some((top, directory)) => PublicShell::showing_only_files(
                        top,
                        &top.join(directory),
                        Arc::clone(&self.repository.files),
                    ),
                    None => PublicShell::starting_anywhere(None),
                };
                let words: Vec<_> = std::iter::once(&ran.program)
                    .chain(&ran.args)
                    .map(String::as_str)
                    .collect();
                let typed = shell::typed(&words);
                let shown = shell.command_with_its_paths(&typed);
                self.others
                    .entry(typed)
                    .or_default()
                    .runs(ran, &shell, shown)
                    .record(session, call.at);
            }
        }
    }

    fn documented(&mut self, text: &str) {
        for (ran, _) in commands(text, Path::new("/")) {
            self.listed.entry(ran).or_default();
        }
    }

    pub fn usage(&self, script: &Script) -> Option<Usage> {
        if self.sessions == 0 {
            return None;
        }
        let parts = self
            .repository
            .listed(script)
            .map(|(ran, directory)| {
                let places = self.listed.get(&ran)?;
                Some((places.by_directory.get(&directory)?, &places.unplaced))
            })
            .collect::<Option<Vec<_>>>()?;
        let Some((&(first, unplaced), rest)) = parts.split_first() else {
            return Some(Seen::default().usage());
        };
        if rest.is_empty() && unplaced.is_empty() {
            return Some(first.usage());
        }
        let mut confirmed = first.clone();
        let mut possible: BTreeSet<_> = first.sessions.keys().chain(unplaced).copied().collect();
        for &(part, unplaced) in rest {
            possible.retain(|id| part.sessions.contains_key(id) || unplaced.contains(id));
            confirmed.sessions.retain(|id, last| {
                let Some(at) = part.sessions.get(id) else {
                    return false;
                };
                *last = (*last).max(*at);
                true
            });
        }
        let mut usage = confirmed.usage();
        let extra = possible.len() - usage.sessions;
        usage.unplaced_sessions = (extra > 0).then_some(extra);
        Some(usage)
    }

    pub fn undocumented(self) -> Vec<Undocumented> {
        let mut totals = BTreeMap::new();
        for other in self.others.values() {
            other.count_files(&mut totals);
        }
        let mut rows = BTreeMap::<String, Seen>::new();
        for (typed, other) in &self.others {
            if let Some((masked, runs)) = other.unnamed(typed, &totals) {
                rows.entry(masked).or_default().merge(&runs);
            }
        }
        for (command, seen) in totals {
            if seen.frequent() {
                rows.entry(command.public.clone()).or_default().merge(&seen);
            }
        }
        let mut frequent: Vec<_> = rows
            .into_iter()
            .map(|(command, seen)| Undocumented {
                command,
                usage: seen.usage(),
            })
            .collect();
        frequent.sort_by_key(|other| Reverse(other.usage.sessions));
        frequent
    }
}

impl Places {
    fn record(&mut self, directory: Option<&Path>, session: usize, at: Option<Timestamp>) {
        let found = if self.by_directory.len() == 1 {
            self.by_directory.values_mut().next()
        } else {
            directory.and_then(|dir| self.by_directory.get_mut(dir))
        };
        if let Some(found) = found {
            found.record(session, at);
        } else if !self.by_directory.is_empty() {
            self.unplaced.insert(session);
        }
    }
}
