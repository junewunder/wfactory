mod session;

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use serde::Serialize;
use wf::hook::App;

use self::session::{Session, WrittenBySubagents};
use crate::check::NamedChecks;
use crate::checkouts::Checkouts;
use crate::event::{Event, What};
use crate::sessions::OpenedTranscripts;
use crate::{codex, read as claude_code};

pub(crate) const OUTSIDE: &str = "(outside the checkout)";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Size {
    pub(crate) at: Timestamp,
    pub(crate) tokens_before: Option<u64>,
    pub(crate) tokens_after: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ToolAnswers {
    pub(crate) tool: String,
    pub(crate) answers: u64,
    pub(crate) bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FileReadAgain {
    pub(crate) file: String,
    pub(crate) sessions: u64,
    pub(crate) reads: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Compacted {
    pub(crate) session: String,
    pub(crate) compactions: Vec<Size>,
    pub(crate) reads_since: u64,
    pub(crate) reads_again: u64,
    pub(crate) checks_since: u64,
    pub(crate) checks_again: u64,
    pub(crate) files: Vec<FileReadAgain>,
    pub(crate) answers_before: Vec<ToolAnswers>,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct Total {
    pub(crate) sessions: u64,
    pub(crate) compacted: u64,
    pub(crate) compactions: u64,
    pub(crate) tokens_before: u64,
    pub(crate) tokens_after: u64,
    pub(crate) compactions_of_unknown_size_before: u64,
    pub(crate) compactions_of_unknown_size_after: u64,
    pub(crate) reads_since: u64,
    pub(crate) reads_again: u64,
    pub(crate) checks_since: u64,
    pub(crate) checks_again: u64,
    pub(crate) broken_lines: u64,
    pub(crate) files: Vec<FileReadAgain>,
    pub(crate) answers_before: Vec<ToolAnswers>,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct Compactions {
    pub(crate) sessions: Vec<Compacted>,
    pub(crate) all: Total,
}

#[derive(Default)]
struct Glance {
    first_folder: Option<PathBuf>,
    last: Option<Timestamp>,
    is_compacted: bool,
    broken_lines: u64,
}

pub(crate) struct ReadSession {
    broken_lines: u64,
    compacted: Option<Compacted>,
}

impl Size {
    pub(crate) fn is_known_on_one_side_only(&self) -> bool {
        self.tokens_before.is_some() != self.tokens_after.is_some()
    }
}

fn add_answers(all: &mut Vec<ToolAnswers>, more: impl IntoIterator<Item = ToolAnswers>) {
    for one in more {
        match all.iter_mut().find(|known| known.tool == one.tool) {
            Some(known) => {
                known.answers += one.answers;
                known.bytes += one.bytes;
            }
            None => all.push(one),
        }
    }
    all.sort_by(|one, other| (other.bytes, &one.tool).cmp(&(one.bytes, &other.tool)));
}

fn each_event(app: App, path: &Path, take: impl FnMut(Event)) -> anyhow::Result<u64> {
    let cannot_read = || format!("cannot read the transcript {}", path.display());
    let lines = BufReader::new(File::open(path).with_context(cannot_read)?);
    match app {
        App::Codex => codex::read(lines, take).map(|not_read| not_read.broken_lines),
        _ => claude_code::read(lines, take),
    }
    .with_context(cannot_read)
}

impl Glance {
    fn at(app: App, own: &Path) -> anyhow::Result<Glance> {
        let mut glance = Glance::default();
        glance.broken_lines = each_event(app, own, |event| {
            glance.last = glance.last.max(Some(event.at));
            if glance.first_folder.is_none() {
                glance.first_folder.clone_from(&event.folder);
            }
            glance.is_compacted |= matches!(event.what, What::Compaction { .. })
                && !event.by_subagent
                && !event.is_copied_from_another_session;
        })?;
        Ok(glance)
    }
}

pub(crate) fn read(
    app: App,
    found: &OpenedTranscripts,
    since: Timestamp,
    named: &NamedChecks,
    checkouts: &Checkouts,
) -> anyhow::Result<Option<ReadSession>> {
    let glance = Glance::at(app, &found.own)?;
    if glance.last.is_none_or(|last| last < since) {
        return Ok(None);
    }
    let mut read = ReadSession {
        broken_lines: glance.broken_lines,
        compacted: None,
    };
    if glance.is_compacted {
        let mut subagents = WrittenBySubagents::default();
        for path in &found.of_its_subagents {
            read.broken_lines += each_event(app, path, |event| subagents.take(event, named))?;
        }
        let checkouts = checkouts.with_the_one_it_started_in(glance.first_folder.as_deref());
        let mut session = Session::new(&found.session, named, checkouts, subagents);
        each_event(app, &found.own, |event| session.take(event))?;
        read.compacted = Some(session.end());
    }
    Ok(Some(read))
}

impl Compactions {
    pub(crate) fn add(&mut self, read: Option<ReadSession>) {
        let Some(read) = read else { return };
        self.all.sessions += 1;
        self.all.broken_lines += read.broken_lines;
        self.sessions.extend(read.compacted);
    }

    pub(crate) fn in_order(mut self) -> Compactions {
        let mut files: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
        let all = &mut self.all;
        for session in &self.sessions {
            all.compacted += 1;
            all.reads_since += session.reads_since;
            all.reads_again += session.reads_again;
            all.checks_since += session.checks_since;
            all.checks_again += session.checks_again;
            for size in &session.compactions {
                all.compactions += 1;
                all.tokens_before += size.tokens_before.unwrap_or_default();
                all.tokens_after += size.tokens_after.unwrap_or_default();
                all.compactions_of_unknown_size_before += u64::from(size.tokens_before.is_none());
                all.compactions_of_unknown_size_after += u64::from(size.tokens_after.is_none());
            }
            for read in &session.files {
                let (sessions, reads) = files.entry(&read.file).or_default();
                *sessions += read.sessions;
                *reads += read.reads;
            }
            add_answers(&mut all.answers_before, session.answers_before.clone());
        }
        all.files = files
            .into_iter()
            .map(|(file, (sessions, reads))| FileReadAgain {
                file: file.to_owned(),
                sessions,
                reads,
            })
            .collect();
        all.files
            .sort_by_key(|file| Reverse((file.sessions, file.reads)));
        self.sessions.sort_by_key(|session| {
            Reverse((
                session.reads_again,
                session.compactions.last().map(|size| size.at),
            ))
        });
        self
    }
}
