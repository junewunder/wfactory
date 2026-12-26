use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use wf::hook::{App, Call};

use super::commits::{Commit, Repository, SaidNothing, may_commit, told_in};
use super::near::{Near, Text};
use crate::event::{Event, What};
use crate::line::Sender;
use crate::read::read;
use crate::sessions::OpenedTranscripts;

const LOOKED_AT_ONCE_BYTES: u64 = 64 << 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Awaited {
    began: Timestamp,
    #[serde(skip)]
    files_not_named_yet: Vec<PathBuf>,
    files: Vec<String>,
    commits_with: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ReadSoFar {
    length: u64,
    read_to: u64,
    awaited: BTreeMap<String, Awaited>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Indexed {
    pub session: String,
    pub own: PathBuf,
    pub folder: Option<PathBuf>,
    pub first: Option<Timestamp>,
    pub last: Option<Timestamp>,
    pub typed: Vec<String>,
    said: Vec<String>,
    said_last: Option<String>,
    pub files: BTreeSet<String>,
    pub commits: Vec<Commit>,
    transcripts: BTreeMap<PathBuf, ReadSoFar>,
}

#[derive(Default)]
struct Gathered {
    typed: Vec<String>,
    said: Vec<String>,
    said_last: Option<String>,
    files_not_named_yet: BTreeSet<PathBuf>,
    files: BTreeSet<String>,
    commits: Vec<Commit>,
    said_nothing: Vec<SaidNothing>,
    folders: BTreeSet<PathBuf>,
    folder: Option<PathBuf>,
    first: Option<Timestamp>,
    last: Option<Timestamp>,
}

pub struct ReadNow {
    pub indexed: Indexed,
    pub transcripts: usize,
}

enum ReadOn {
    To(ReadSoFar),
    WasRewritten,
}

pub fn bring_up_to_date(
    known: Option<Indexed>,
    found: &OpenedTranscripts,
    has_typed_words: bool,
    near: &mut Near,
    repository: &Repository<'_>,
) -> anyhow::Result<ReadNow> {
    if let Some(known) = known.filter(|known| known.own == found.own)
        && let Some(read) = known.read_on(found, has_typed_words, near, repository)?
    {
        return Ok(read);
    }
    Indexed::nothing_of(found)
        .read_on(found, has_typed_words, near, repository)?
        .with_context(|| {
            format!(
                "the transcript {} was rewritten while it was read: search again",
                found.own.display()
            )
        })
}

impl Indexed {
    fn nothing_of(found: &OpenedTranscripts) -> Indexed {
        Indexed {
            session: found.session.clone(),
            own: found.own.clone(),
            folder: None,
            first: None,
            last: None,
            typed: Vec::new(),
            said: Vec::new(),
            said_last: None,
            files: BTreeSet::new(),
            commits: Vec::new(),
            transcripts: BTreeMap::new(),
        }
    }

    pub fn transcripts(&self) -> impl Iterator<Item = &Path> {
        self.transcripts.keys().map(PathBuf::as_path)
    }

    pub fn said(&self) -> impl Iterator<Item = &String> {
        self.said.iter().chain(&self.said_last)
    }

    fn read_on(
        mut self,
        found: &OpenedTranscripts,
        has_typed_words: bool,
        near: &mut Near,
        repository: &Repository<'_>,
    ) -> anyhow::Result<Option<ReadNow>> {
        let mut gathered = Gathered {
            said_last: self.said_last.take(),
            ..Gathered::default()
        };
        let mut transcripts = 0;
        for path in found.files() {
            let unread = || format!("cannot read the transcript {}", path.display());
            let length = match std::fs::metadata(path) {
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                about => about.with_context(unread)?.len(),
            };
            let so_far = self.transcripts.remove(path).unwrap_or_default();
            if so_far.length == length {
                self.transcripts.insert(path.to_path_buf(), so_far);
                continue;
            }
            let is_its_own = path == found.own;
            let whose = Whose {
                typed: is_its_own && has_typed_words,
                said: is_its_own,
            };
            match gathered
                .read_transcript(path, length, so_far, whose)
                .with_context(unread)?
            {
                ReadOn::WasRewritten => return Ok(None),
                ReadOn::To(so_far) => self.transcripts.insert(path.to_path_buf(), so_far),
            };
            transcripts += 1;
        }
        if transcripts == 0 {
            self.said_last = gathered.said_last;
        } else {
            gathered.folders.extend(self.folder.clone());
            let text = near.text_of(&gathered.folders);
            self.add(gathered, &text, repository);
        }
        Ok(Some(ReadNow {
            indexed: self,
            transcripts,
        }))
    }

    fn add(&mut self, gathered: Gathered, text: &Text, repository: &Repository<'_>) {
        self.folder = self.folder.take().or(gathered.folder);
        self.first = self.first.into_iter().chain(gathered.first).min();
        self.last = self.last.max(gathered.last);
        for typed in gathered.typed {
            let typed = text.hide(&typed);
            if !self.typed.contains(&typed) {
                self.typed.push(typed);
            }
        }
        self.said
            .extend(gathered.said.iter().map(|said| text.hide(said)));
        self.said_last = gathered.said_last.map(|said| text.hide(&said));
        let named_before = gathered.files.iter().map(|file| text.hide(file));
        let named_now = gathered.files_not_named_yet.iter();
        self.files
            .extend(named_before.chain(named_now.map(|file| text.name_of(file))));
        let quiet = gathered
            .said_nothing
            .iter()
            .flat_map(|call| repository.made_by(call, |subject| text.hide(subject)));
        for commit in gathered.commits.into_iter().chain(quiet) {
            let commit = Commit {
                subject: text.hide(&commit.subject),
                ..commit
            };
            if !self.commits.contains(&commit) {
                self.commits.push(commit);
            }
        }
        for awaited in self
            .transcripts
            .values_mut()
            .flat_map(|read| read.awaited.values_mut())
        {
            let named = std::mem::take(&mut awaited.files_not_named_yet);
            awaited
                .files
                .extend(named.iter().map(|file| text.name_of(file)));
            if let Some(command) = &mut awaited.commits_with {
                *command = text.hide(command);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Whose {
    typed: bool,
    said: bool,
}

impl Gathered {
    fn read_transcript(
        &mut self,
        path: &Path,
        length: u64,
        so_far: ReadSoFar,
        whose: Whose,
    ) -> std::io::Result<ReadOn> {
        let from = so_far.read_to;
        if length < so_far.length {
            return Ok(ReadOn::WasRewritten);
        }
        let mut file = File::open(path)?;
        if from > 0 {
            let mut before = [0];
            file.seek(SeekFrom::Start(from - 1))?;
            file.read_exact(&mut before)?;
            if before != *b"\n" {
                return Ok(ReadOn::WasRewritten);
            }
        }
        let read_to = end_of_the_last_line(&mut file, from, length)?;
        file.seek(SeekFrom::Start(from))?;
        let mut awaited = so_far.awaited;
        read(BufReader::new(file.take(read_to - from)), |event| {
            self.take(event, whose, &mut awaited);
        })?;
        Ok(ReadOn::To(ReadSoFar {
            length,
            read_to,
            awaited,
        }))
    }

    fn take(&mut self, event: Event, whose: Whose, awaited: &mut BTreeMap<String, Awaited>) {
        let at = event.at;
        self.first = Some(self.first.map_or(at, |first| first.min(at)));
        self.last = self.last.max(Some(at));
        if let Some(folder) = event.folder {
            if whose.said && self.folder.is_none() {
                self.folder = Some(folder.clone());
            }
            self.folders.insert(folder);
        }
        let in_the_conversation = whose.said && !event.by_subagent;
        match event.what {
            What::Message { from, text } if in_the_conversation && from != Sender::App => {
                self.said.extend(self.said_last.take());
                if whose.typed && from == Sender::Person {
                    self.typed.push(text);
                }
            }
            What::Answer { text, .. } if in_the_conversation => self.said_last = Some(text),
            What::Call {
                id: Some(id),
                tool,
                input,
                cwd,
            } => {
                let call = Call {
                    id: None,
                    tool,
                    input,
                };
                let app = App::ClaudeCode;
                let folder = cwd.unwrap_or_default();
                let edited = app.edited_files(&call);
                let files: Vec<PathBuf> = edited.iter().map(|file| folder.join(file)).collect();
                let commits_with = app
                    .shell_command(&call)
                    .filter(|command| may_commit(command))
                    .map(str::to_owned);
                if !files.is_empty() || commits_with.is_some() {
                    let call = Awaited {
                        began: at,
                        files_not_named_yet: files,
                        files: Vec::new(),
                        commits_with,
                    };
                    awaited.insert(id, call);
                }
            }
            What::Result {
                call: Some(call),
                failed,
                refused,
                left_running,
                said,
                ..
            } => {
                let Some(call) = awaited.remove(&call).filter(|_| !refused) else {
                    return;
                };
                if !failed {
                    self.files.extend(call.files);
                    self.files_not_named_yet.extend(call.files_not_named_yet);
                }
                if let Some(command) = call.commits_with {
                    let told = told_in(&said);
                    if told.is_empty() && left_running.is_none() {
                        self.said_nothing.push(SaidNothing {
                            command,
                            began: call.began,
                            ended: at,
                        });
                    }
                    self.commits.extend(told);
                }
            }
            _ => {}
        }
    }
}

fn end_of_the_last_line(file: &mut File, from: u64, to: u64) -> std::io::Result<u64> {
    let mut end = to;
    while end > from {
        let start = end.saturating_sub(LOOKED_AT_ONCE_BYTES).max(from);
        file.seek(SeekFrom::Start(start))?;
        let mut looked_at = Vec::new();
        file.by_ref()
            .take(end - start)
            .read_to_end(&mut looked_at)?;
        if let Some(newline) = looked_at.iter().rposition(|byte| *byte == b'\n') {
            return Ok(start + newline as u64 + 1);
        }
        end = start;
    }
    Ok(from)
}
