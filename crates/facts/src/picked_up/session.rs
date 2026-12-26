use std::collections::{BTreeSet, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use wf::report::BASH_TOOL;
use wf::report::shell::files_written;

use super::CALLS_JUDGED_WITHOUT_AN_EDIT;
use super::known::Known;
use super::reads::{Call, ReadBy, Reader, Way};
use crate::event::{Event, What};
use crate::line::Sender;
use crate::read::read as read_events;
use crate::reading::edits;
use crate::sessions::OpenedTranscripts;

const STARTS_ANOTHER: [&str; 4] = ["Agent", "Task", "__delegate_task", "__t3_thread_launch"];
const SCRATCH_FOLDERS: [&str; 3] = ["/tmp", "/var/tmp", "/private/tmp"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Began {
    pub ways: BTreeSet<Way>,
    pub calls: u64,
    pub took: SignedDuration,
    pub sessions_read: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Started {
    pub at: Timestamp,
    pub edited: bool,
    pub began: Option<Began>,
    pub pointed: Option<bool>,
}

struct Pick {
    call: Option<String>,
    nth: usize,
    in_shell: bool,
    read: ReadBy,
    took: SignedDuration,
}

struct Open {
    reply: Option<String>,
    since: Timestamp,
    pick: usize,
}

struct Picking<'k> {
    own: &'k str,
    known: &'k Known,
    reader: Reader<'k>,
    first: Option<(Timestamp, Option<bool>)>,
    last: Timestamp,
    folder: PathBuf,
    calls: usize,
    edited: bool,
    picks: Vec<Pick>,
    open: Option<Open>,
    reply: Option<String>,
    starting_another: HashSet<String>,
    pointed: Option<bool>,
}

fn is_scratch(path: &Path, folder: &Path) -> bool {
    !path.starts_with(folder)
        && SCRATCH_FOLDERS
            .iter()
            .any(|scratch| path.starts_with(scratch))
}

fn edits_the_work(tool: &str, input: &Value, folder: &Path) -> bool {
    let command = input["command"].as_str().filter(|_| tool == BASH_TOOL);
    if !edits(tool, command, Some(folder)) {
        return false;
    }
    let is_of_the_work = |path: &Path| !is_scratch(path, folder);
    match command {
        Some(command) => {
            let files = files_written(command, folder);
            files.something_not_named
                || files
                    .named
                    .iter()
                    .chain(&files.only_removed)
                    .any(|path| is_of_the_work(path))
        }
        None => input["file_path"]
            .as_str()
            .is_none_or(|path| is_of_the_work(Path::new(path))),
    }
}

impl<'k> Picking<'k> {
    fn of(own: &'k str, known: &'k Known) -> Picking<'k> {
        Picking {
            own,
            known,
            reader: Reader::of(own, known),
            first: None,
            last: Timestamp::UNIX_EPOCH,
            folder: PathBuf::new(),
            calls: 0,
            edited: false,
            picks: Vec::new(),
            open: None,
            reply: None,
            starting_another: HashSet::new(),
            pointed: None,
        }
    }

    fn take(&mut self, event: Event) {
        if event.by_subagent {
            return;
        }
        self.first.get_or_insert((event.at, event.headless));
        match event.what {
            What::Tokens { reply, .. } => {
                let goes_on =
                    reply.is_some() && self.open.as_ref().is_some_and(|open| open.reply == reply);
                if !goes_on {
                    self.close(event.at);
                }
                self.reply = reply;
            }
            What::Call {
                id,
                tool,
                input,
                cwd,
            } => {
                if let Some(cwd) = cwd {
                    self.folder = cwd;
                }
                self.called(id, &tool, &input, event.at);
            }
            What::Result {
                call,
                failed,
                refused,
                said,
                ..
            } => {
                let starts = call
                    .as_ref()
                    .is_some_and(|call| self.starting_another.remove(call));
                if starts && !failed {
                    self.reader.started_another(&said);
                }
                if failed && call.is_some() {
                    let pick = self.picks.iter_mut().find(|pick| pick.call == call);
                    if let Some(pick) = pick.filter(|pick| refused || !pick.in_shell) {
                        pick.read.clear();
                    }
                }
            }
            What::Message { from, text } => {
                if from == Sender::Person {
                    self.close(event.at);
                    self.pointed.get_or_insert_with(|| {
                        self.known.is_pointed_at_an_earlier_session(&text, self.own)
                    });
                }
            }
            What::Interruption => self.close(event.at),
            What::Answer { .. } | What::Compaction | What::ProviderError => {}
        }
        self.last = self.last.max(event.at);
    }

    fn called(&mut self, id: Option<String>, tool: &str, input: &Value, at: Timestamp) {
        self.calls += 1;
        if self.edited {
            return;
        }
        if STARTS_ANOTHER
            .iter()
            .any(|starts| match starts.strip_prefix("__") {
                Some(_) => tool.ends_with(starts),
                None => tool == *starts,
            })
        {
            self.starting_another.extend(id.clone());
        }
        let read = self.reader.read_by(&Call {
            tool,
            input,
            folder: &self.folder,
            at,
        });
        let in_shell = tool == BASH_TOOL;
        if !read.is_empty() {
            if self.open.is_none() {
                self.open = Some(Open {
                    reply: self.reply.clone(),
                    since: at,
                    pick: self.picks.len(),
                });
            }
            self.picks.push(Pick {
                call: id,
                nth: self.calls,
                in_shell,
                read,
                took: SignedDuration::ZERO,
            });
        }
        self.edited = edits_the_work(tool, input, &self.folder);
    }

    fn close(&mut self, at: Timestamp) {
        if let Some(open) = self.open.take()
            && let Some(pick) = self.picks.get_mut(open.pick)
        {
            pick.took = at.duration_since(open.since).max(SignedDuration::ZERO);
        }
    }

    fn started(mut self) -> Option<Started> {
        let (at, headless) = self.first?;
        if headless == Some(true) {
            return None;
        }
        self.close(self.last);
        let judged: Vec<&Pick> = self
            .picks
            .iter()
            .filter(|pick| self.edited || pick.nth <= CALLS_JUDGED_WITHOUT_AN_EDIT)
            .filter(|pick| !pick.read.is_empty())
            .collect();
        let sessions: BTreeSet<&String> = judged
            .iter()
            .flat_map(|pick| pick.read.values().flatten())
            .collect();
        let began = (!judged.is_empty()).then(|| Began {
            ways: judged
                .iter()
                .flat_map(|pick| pick.read.keys().copied())
                .collect(),
            calls: judged.len() as u64,
            took: judged.iter().fold(SignedDuration::ZERO, |sum, pick| {
                sum.saturating_add(pick.took)
            }),
            sessions_read: sessions.len(),
        });
        Some(Started {
            at,
            edited: self.edited,
            began,
            pointed: self.pointed,
        })
    }
}

pub(super) fn read(opened: &OpenedTranscripts, known: &Known) -> anyhow::Result<Option<Started>> {
    let cannot_read = || format!("cannot read the transcript {}", opened.own.display());
    let file = File::open(&opened.own).with_context(cannot_read)?;
    let mut picking = Picking::of(&opened.session, known);
    read_events(BufReader::new(file), |event| picking.take(event)).with_context(cannot_read)?;
    Ok(picking.started())
}
