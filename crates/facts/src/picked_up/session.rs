use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use wf::report::BASH_TOOL;
use wf::report::shell::{FilesWritten, files_written};

use super::CALLS_JUDGED_WITHOUT_AN_EDIT;
use super::known::Known;
use super::reads::{Call, ReadBy, Reader, Way};
use crate::event::{Event, What, events_of};
use crate::formats::{Fact, Format, Formats};
use crate::line::Sender;
use crate::read::{Seen, read_lines};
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
    starting_another: HashMap<String, String>,
    in_shell: HashSet<String>,
    pointed: Option<bool>,
}

fn is_scratch(path: &Path, folder: &Path) -> bool {
    !path.starts_with(folder)
        && SCRATCH_FOLDERS
            .iter()
            .any(|scratch| path.starts_with(scratch))
}

fn written_by(tool: &str, input: &Value, folder: &Path) -> FilesWritten {
    let mut files = FilesWritten::default();
    if tool == BASH_TOOL {
        let command = input["command"].as_str();
        return command.map_or(files, |command| files_written(command, folder));
    }
    if edits(tool, None, None) {
        match input["file_path"].as_str() {
            Some(path) => files.named.push(folder.join(path)),
            None => files.something_not_named = true,
        }
    }
    files
}

fn edits_the_work(tool: &str, input: &Value, folder: &Path, files: &FilesWritten) -> bool {
    edits(tool, input["command"].as_str(), Some(folder))
        && (files.something_not_named
            || files
                .named
                .iter()
                .chain(&files.only_removed)
                .any(|path| !is_scratch(path, folder)))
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
            starting_another: HashMap::new(),
            in_shell: HashSet::new(),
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
                    .and_then(|call| self.starting_another.remove(call));
                if let Some(tool) = starts.filter(|_| !failed) {
                    self.reader.started_another(&tool, &said);
                }
                if failed && let Some(call) = call {
                    let did_nothing = refused || !self.in_shell.remove(&call);
                    if did_nothing {
                        self.reader.did_not_write(&call);
                        let mut picks = self.picks.iter_mut();
                        if let Some(pick) = picks.find(|pick| pick.call.as_ref() == Some(&call)) {
                            pick.read.clear();
                        }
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
            What::Answer { .. }
            | What::HookAnswered { .. }
            | What::Compaction { .. }
            | What::ProviderError { .. } => {}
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
            self.starting_another
                .extend(id.clone().map(|id| (id, tool.to_owned())));
        }
        let writes = written_by(tool, input, &self.folder);
        let read = self.reader.read_by(&Call {
            tool,
            input,
            folder: &self.folder,
            at,
            id: id.as_deref(),
            writes: &writes,
        });
        if tool == BASH_TOOL {
            self.in_shell.extend(id.clone());
        }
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
                read,
                took: SignedDuration::ZERO,
            });
        }
        self.edited = edits_the_work(tool, input, &self.folder, &writes);
    }

    fn close(&mut self, at: Timestamp) {
        if let Some(open) = self.open.take()
            && let Some(pick) = self.picks.get_mut(open.pick)
        {
            pick.took = at.duration_since(open.since).max(SignedDuration::ZERO);
        }
    }

    fn is_a_programs(&self) -> bool {
        matches!(self.first, Some((_, Some(true))))
    }

    fn started(mut self) -> Option<Started> {
        let (at, _) = self.first?;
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

pub(super) enum Picked {
    Started(Started),
    NotAPersons,
    NotUnderstood {
        at: Option<Timestamp>,
        formats: Vec<Format>,
    },
}

pub(super) fn read(opened: &OpenedTranscripts, known: &Known) -> anyhow::Result<Picked> {
    let cannot_read = || format!("cannot read the transcript {}", opened.own.display());
    let file = File::open(&opened.own).with_context(cannot_read)?;
    let mut picking = Picking::of(&opened.session, known);
    let mut formats = Formats::default();
    read_lines(BufReader::new(file), |seen| {
        formats.see(&seen);
        if let Seen::Line(line) = seen {
            for event in events_of(*line) {
                picking.take(event);
            }
        }
    })
    .with_context(cannot_read)?;
    if picking.is_a_programs() {
        return Ok(Picked::NotAPersons);
    }
    let mut not_understood = formats.judged();
    not_understood.retain(|format| {
        [Fact::Calls, Fact::Edits, Fact::Times]
            .iter()
            .any(|needed| format.unknown.contains(needed))
    });
    if !not_understood.is_empty() {
        return Ok(Picked::NotUnderstood {
            at: picking.first.map(|(at, _)| at),
            formats: not_understood,
        });
    }
    Ok(picking
        .started()
        .map_or(Picked::NotAPersons, Picked::Started))
}
