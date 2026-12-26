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

struct Repository {
    worktrees: Vec<PathBuf>,
    files: Arc<BTreeSet<String>>,
}

impl Repository {
    fn worktree(&self, folder: &Path) -> Option<&Path> {
        self.worktrees
            .iter()
            .find(|top| folder.starts_with(top))
            .map(PathBuf::as_path)
    }

    fn public(&self, ran: &Ran, place: Option<(&Path, &Path)>) -> String {
        let mut shell = match place {
            Some((top, folder)) => {
                PublicShell::showing_only_files(top, folder, Arc::clone(&self.files))
            }
            None => PublicShell::starting_anywhere(None),
        };
        let words: Vec<_> = std::iter::once(&ran.program)
            .chain(&ran.args)
            .map(String::as_str)
            .collect();
        shell.command(&shell::typed(&words))
    }
}

#[derive(Default)]
pub(super) struct History {
    pub sessions: usize,
    listed: BTreeMap<Ran, Places>,
    others: BTreeMap<(Ran, String), Seen>,
}

fn commands(text: &str, start: &Path) -> impl Iterator<Item = (Ran, Option<PathBuf>)> + use<> {
    shell::placed(&shell::pipelines(text), start, Variables::new())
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

fn listed(script: &Script) -> impl Iterator<Item = (Ran, PathBuf)> {
    let start = Path::new("/").join(&script.directory);
    commands(&script.command, &start)
        .map(move |(ran, folder)| (ran, folder.unwrap_or_else(|| start.clone())))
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
            .collect();
        worktrees.sort_by_key(|tree| Reverse(tree.components().count()));
        let repository = Repository {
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
                    history.observe(&call, top, session, &repository);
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
            for (ran, directory) in listed(script) {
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

    fn observe(
        &mut self,
        call: &lane::KeptCall,
        top: &Path,
        session: usize,
        repository: &Repository,
    ) {
        if call.call.name != BASH_TOOL || !call.call.refusals.is_empty() {
            return;
        }
        let start = call.cwd.as_deref().unwrap_or(top);
        for (ran, folder) in commands(&call.call.input, start) {
            let place = match folder.as_deref() {
                Some(folder) => {
                    let Some(top) = repository.worktree(folder) else {
                        continue;
                    };
                    Some((top, folder))
                }
                None => None,
            };
            if let Some(places) = self.listed.get_mut(&ran) {
                let directory = place.and_then(|(top, folder)| folder.strip_prefix(top).ok());
                places.record(directory, session, call.at);
            } else {
                let public = repository.public(&ran, place);
                self.others
                    .entry((ran, public))
                    .or_default()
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
        let parts = listed(script)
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

    pub fn undocumented(&self) -> Vec<Undocumented> {
        let mut frequent: Vec<_> = self
            .others
            .iter()
            .filter(|(_, seen)| seen.sessions.len() >= FREQUENT)
            .map(|((_, command), seen)| Undocumented {
                command: command.clone(),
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
            directory.and_then(|dir| self.by_directory.get_mut(&Path::new("/").join(dir)))
        };
        if let Some(found) = found {
            found.record(session, at);
        } else if !self.by_directory.is_empty() {
            self.unplaced.insert(session);
        }
    }
}
