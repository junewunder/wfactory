use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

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
    pub last_run: Option<Timestamp>,
}

#[derive(Serialize)]
pub(super) struct Undocumented {
    pub command: String,
    #[serde(flatten)]
    pub usage: Usage,
}

#[derive(Default)]
struct Seen {
    sessions: BTreeSet<usize>,
    last_run: Option<Timestamp>,
}

impl Seen {
    fn record(&mut self, session: usize, at: Option<Timestamp>) {
        self.sessions.insert(session);
        self.last_run = self.last_run.max(at);
    }

    fn usage(&self) -> Usage {
        Usage {
            sessions: self.sessions.len(),
            last_run: self.last_run,
        }
    }
}

#[derive(Default)]
pub(super) struct History {
    pub sessions: usize,
    listed: BTreeMap<Ran, BTreeMap<PathBuf, Seen>>,
    others: BTreeMap<Ran, Seen>,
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
    commands(&script.command, &start).filter_map(|(ran, folder)| Some((ran, folder?)))
}

impl History {
    pub fn read(listing: &Listing, state_dir: Option<&Path>) -> anyhow::Result<Self> {
        let mut history = Self::default();
        let Some(projects) = lane::default_projects_dir() else {
            return Ok(history);
        };
        let checkout = folders_of(Path::new(&listing.top), state_dir, &projects)?;
        if checkout.read.is_empty() {
            return Ok(history);
        }
        history.index(listing);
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

    fn index(&mut self, listing: &Listing) {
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
            let directory = folder
                .as_deref()
                .and_then(|path| path.strip_prefix(top).ok());
            self.record(ran, directory, session, call.at);
        }
    }

    fn documented(&mut self, text: &str) {
        for (ran, _) in commands(text, Path::new("/")) {
            self.listed.entry(ran).or_default();
        }
    }

    fn record(
        &mut self,
        ran: Ran,
        directory: Option<&Path>,
        session: usize,
        at: Option<Timestamp>,
    ) {
        let Some(places) = self.listed.get_mut(&ran) else {
            return self.others.entry(ran).or_default().record(session, at);
        };
        let found = if places.len() == 1 {
            places.values_mut().next()
        } else {
            directory.and_then(|dir| places.get_mut(&Path::new("/").join(dir)))
        };
        if let Some(found) = found {
            found.record(session, at);
        }
    }

    pub fn usage(&self, script: &Script) -> Option<Usage> {
        if self.sessions == 0 {
            return None;
        }
        let mut seen = Seen::default();
        for (ran, directory) in listed(script) {
            if let Some(found) = self.listed.get(&ran)?.get(&directory) {
                seen.sessions.extend(&found.sessions);
                seen.last_run = seen.last_run.max(found.last_run);
            }
        }
        Some(seen.usage())
    }

    pub fn undocumented(&self) -> Vec<Undocumented> {
        let mut frequent: Vec<_> = self
            .others
            .iter()
            .filter(|(_, seen)| seen.sessions.len() >= FREQUENT)
            .map(|(ran, seen)| {
                let words: Vec<_> = std::iter::once(&ran.program)
                    .chain(&ran.args)
                    .map(String::as_str)
                    .collect();
                Undocumented {
                    command: PublicShell::starting_anywhere(None).command(&shell::typed(&words)),
                    usage: seen.usage(),
                }
            })
            .collect();
        frequent.sort_by_key(|other| Reverse(other.usage.sessions));
        frequent
    }
}
