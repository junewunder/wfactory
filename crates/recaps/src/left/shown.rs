use std::fmt;
use std::path::PathBuf;

use jiff::Timestamp;
use serde::Serialize;
use together::Session;

use super::noted::{Its, Other, When};
use super::reading::{Blob, Commit, FileLeft, Stash, Tree};
use crate::recap::{Cut, Typed, counted, minute};

const MOST_FILES: usize = 10;
pub const LETTERS_OF_A_COMMIT: usize = 10;

#[derive(Debug, Clone, Serialize)]
pub struct ShownFile {
    path: String,
    added: Option<u64>,
    removed: Option<u64>,
    deleted: bool,
    perhaps_its: bool,
    also_changed_by: Vec<Other>,
    changed_since_by_someone_not_known: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct InATree {
    work_tree: PathBuf,
    branch: Option<String>,
    last_changed_at: Timestamp,
    lines: u64,
    files: Vec<ShownFile>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InStash {
    name: String,
    id: String,
    says: String,
    branch: Option<String>,
    at: Timestamp,
    perhaps_its: bool,
    perhaps_of: Vec<Session>,
    lines: u64,
    files: Vec<ShownFile>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OnNoRemote {
    id: String,
    subject: String,
    branch: Option<String>,
    at: Timestamp,
    perhaps_its: bool,
    perhaps_of: Vec<Session>,
    lines: u64,
    files: Vec<ShownFile>,
}

#[derive(Debug, Default, Serialize)]
pub struct LeftBy {
    pub uncommitted: Vec<InATree>,
    pub stashes: Vec<InStash>,
    pub commits: Vec<OnNoRemote>,
}

#[derive(Debug, Serialize)]
pub struct Asked {
    first: Option<String>,
    last: Option<String>,
    messages: u64,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    #[serde(flatten)]
    pub session: Session,
    pub asked: Option<Asked>,
    pub ended_at: Option<Timestamp>,
    pub last_seen_at: Option<Timestamp>,
    #[serde(flatten)]
    pub left: LeftBy,
}

#[derive(Debug, Serialize)]
pub struct Left {
    pub sessions: Vec<Entry>,
    pub session_not_known: LeftBy,
    pub open_sessions_left_out: usize,
    pub units_under_way_left_out: usize,
}

pub fn on_one_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

fn lines_of(files: &[ShownFile]) -> u64 {
    files.iter().map(ShownFile::lines).sum()
}

fn perhaps_of(its: Option<&Its<'_>>) -> (bool, Vec<Session>) {
    its.map_or((false, Vec::new()), |its| {
        let others = its.others.iter().map(|other| other.session.clone());
        (its.perhaps, others.collect())
    })
}

impl ShownFile {
    pub fn of(file: &FileLeft, its: Option<&Its<'_>>) -> ShownFile {
        ShownFile {
            path: file.path.to_string_lossy().into_owned(),
            added: file.added,
            removed: file.removed,
            deleted: file.blob == Blob::Gone,
            perhaps_its: its.is_some_and(|its| its.perhaps),
            also_changed_by: its.map(|its| its.others.clone()).unwrap_or_default(),
            changed_since_by_someone_not_known: its
                .is_some_and(|its| its.changed_since_by_someone_not_known),
        }
    }

    fn lines(&self) -> u64 {
        self.added.unwrap_or(0) + self.removed.unwrap_or(0)
    }
}

impl InATree {
    pub fn among<'t>(all: &'t mut Vec<InATree>, tree: &Tree) -> &'t mut InATree {
        let folder = tree.tree.folder();
        let nth = all
            .iter()
            .position(|known| known.work_tree == folder)
            .unwrap_or_else(|| {
                all.push(InATree {
                    work_tree: folder.to_path_buf(),
                    branch: tree.branch.clone(),
                    last_changed_at: Timestamp::MIN,
                    lines: 0,
                    files: Vec::new(),
                });
                all.len() - 1
            });
        &mut all[nth]
    }

    pub fn add(&mut self, file: ShownFile, at: Timestamp) {
        self.last_changed_at = self.last_changed_at.max(at);
        self.lines += file.lines();
        self.files.push(file);
    }
}

impl InStash {
    pub fn of(stash: &Stash, files: Vec<ShownFile>, its: Option<&Its<'_>>) -> InStash {
        let (perhaps_its, perhaps_of) = perhaps_of(its);
        InStash {
            name: format!("stash@{{{}}}", stash.number),
            id: stash.id.clone(),
            says: stash.says.clone(),
            branch: stash.branch.clone(),
            at: stash.at,
            perhaps_its,
            perhaps_of,
            lines: lines_of(&files),
            files,
        }
    }
}

impl OnNoRemote {
    pub fn of(commit: &Commit, files: Vec<ShownFile>, its: Option<&Its<'_>>) -> OnNoRemote {
        let (perhaps_its, perhaps_of) = perhaps_of(its);
        OnNoRemote {
            id: commit.id.clone(),
            subject: commit.subject.clone(),
            branch: commit.branch.clone(),
            at: commit.at,
            perhaps_its,
            perhaps_of,
            lines: lines_of(&files),
            files,
        }
    }
}

impl Asked {
    pub fn of(typed: &Cut<Typed>) -> Asked {
        let text = |typed: &Typed| typed.text.clone();
        Asked {
            first: typed.shown.first().map(text),
            last: typed.shown.iter().skip(1).last().map(text),
            messages: typed.shown.len() as u64 + typed.left_out,
        }
    }
}

impl Entry {
    pub fn last_known_at(&self) -> Option<Timestamp> {
        self.ended_at.or(self.last_seen_at)
    }
}

impl LeftBy {
    fn is_empty(&self) -> bool {
        self.uncommitted.is_empty() && self.stashes.is_empty() && self.commits.is_empty()
    }
}

fn in_lines(lines: u64, files: usize) -> String {
    let files = counted(files as u64, "file");
    format!("{} in {files}", counted(lines, "line"))
}

fn on_branch(branch: Option<&String>) -> String {
    branch.map_or_else(
        || String::from("on no branch"),
        |branch| format!("on {branch}"),
    )
}

fn perhaps(perhaps_its: bool, of: &[Session]) -> String {
    let ids: Vec<&str> = of.iter().map(|session| session.id.as_str()).collect();
    match (perhaps_its, ids.is_empty()) {
        (false, _) => String::new(),
        (true, true) => String::from(", perhaps by this session"),
        (true, false) => format!(", by this session or {}", ids.join(" or ")),
    }
}

impl fmt::Display for ShownFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", on_one_line(&self.path))?;
        match (self.deleted, self.added, self.removed) {
            (true, ..) => write!(f, ", deleted")?,
            (false, None, None) => write!(f, ", lines not known")?,
            _ => write!(f, ", {}", counted(self.lines(), "line"))?,
        }
        let by = |when: When| {
            self.also_changed_by
                .iter()
                .filter(|other| other.changed_it == when)
                .map(|other| other.session.clone())
                .collect::<Vec<_>>()
        };
        write!(f, "{}", perhaps(self.perhaps_its, &by(When::AtOnce)))?;
        for (when, says) in [(When::Before, "before"), (When::Since, "since")] {
            for other in by(when) {
                write!(f, ", also changed {says} by session {}", other.id)?;
            }
        }
        if self.changed_since_by_someone_not_known {
            write!(f, ", changed since by no session known")?;
        }
        Ok(())
    }
}

fn files(f: &mut fmt::Formatter<'_>, files: &[ShownFile]) -> fmt::Result {
    for file in files.iter().take(MOST_FILES) {
        writeln!(f, "    {file}")?;
    }
    if files.len() > MOST_FILES {
        let more = files.len() - MOST_FILES;
        writeln!(f, "    and {more} more, which --json lists")?;
    }
    Ok(())
}

impl fmt::Display for LeftBy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for tree in &self.uncommitted {
            writeln!(
                f,
                "  Uncommitted in {}, {}, last changed {}: {}",
                tree.work_tree.display(),
                on_branch(tree.branch.as_ref()),
                minute(tree.last_changed_at),
                in_lines(tree.lines, tree.files.len())
            )?;
            files(f, &tree.files)?;
        }
        for stash in &self.stashes {
            writeln!(
                f,
                "  {} {:?}, {}, made {}{}: {}",
                stash.name,
                on_one_line(&stash.says),
                on_branch(stash.branch.as_ref()),
                minute(stash.at),
                perhaps(stash.perhaps_its, &stash.perhaps_of),
                in_lines(stash.lines, stash.files.len())
            )?;
            files(f, &stash.files)?;
        }
        for commit in &self.commits {
            let id: String = commit.id.chars().take(LETTERS_OF_A_COMMIT).collect();
            writeln!(
                f,
                "  Commit {id} {:?} on no remote, {}, made {}{}: {}",
                on_one_line(&commit.subject),
                on_branch(commit.branch.as_ref()),
                minute(commit.at),
                perhaps(commit.perhaps_its, &commit.perhaps_of),
                in_lines(commit.lines, commit.files.len())
            )?;
        }
        Ok(())
    }
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let when = match (self.ended_at, self.last_seen_at) {
            (Some(at), _) => format!("ended {}", minute(at)),
            (None, Some(at)) => format!("last seen {}", minute(at)),
            (None, None) => String::from("when it ended is not known"),
        };
        writeln!(
            f,
            "Session {} ({}), {when}",
            self.session.id, self.session.app
        )?;
        match &self.asked {
            None => writeln!(f, "  Asked: not known")?,
            Some(Asked { first: None, .. }) => {
                writeln!(f, "  Asked: no message typed by a person was seen")?;
            }
            Some(Asked {
                first: Some(first),
                last,
                messages,
            }) => {
                writeln!(f, "  Asked: {first}")?;
                if let Some(last) = last {
                    writeln!(f, "  Asked last, of {messages} messages: {last}")?;
                }
            }
        }
        write!(f, "{}", self.left)
    }
}

impl fmt::Display for Left {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts: Vec<String> = self.sessions.iter().map(Entry::to_string).collect();
        if !self.session_not_known.is_empty() {
            parts.push(format!("Session not known\n{}", self.session_not_known));
        }
        if parts.is_empty() {
            parts.push(String::from("No unfinished work was found.\n"));
        }
        let sessions = self.open_sessions_left_out as u64;
        let units = self.units_under_way_left_out as u64;
        let left_out: Vec<String> = [
            (sessions > 0).then(|| counted(sessions, "open session")),
            (units > 0).then(|| format!("{} under way", counted(units, "unit"))),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !left_out.is_empty() {
            parts.push(format!(
                "Left out: the work of {}.\n",
                left_out.join(" and ")
            ));
        }
        write!(f, "{}", parts.join("\n").trim_end())
    }
}
