mod around;
mod checkout;
mod history;
mod parts;
mod pieces;

use std::collections::BTreeMap;

use serde::Serialize;

pub use self::around::{Around, Landings, NoTurn, OnNeitherSide, Side, Sought, Turned, Which};
pub(crate) use self::checkout::Checkout;
pub use self::history::Change;
pub(crate) use self::history::{Changed, History, State};
pub use self::parts::{
    Brings, Brought, Holds, INSTRUCTION_FILES, Kind, Part, Parts, files_in_no_part,
    globs_of_no_file,
};
pub use self::pieces::Fingerprint;

const SHORT_COMMIT: usize = 9;
const FOLDER_END: char = '/';

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Start {
    pub commit: Option<String>,
    pub uncommitted: Vec<String>,
    pub may_miss_some: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Unknown {
    StartNotRecorded,
    MovedWhileItStarted,
    NoCommitYet,
    CommitGone,
}

impl std::fmt::Display for Unknown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Unknown::StartNotRecorded => "nothing recorded the commit it started at",
            Unknown::MovedWhileItStarted => "its checkout may have changed while it started",
            Unknown::NoCommitYet => "its checkout had no commit yet",
            Unknown::CommitGone => "the commit it started at is no longer in this repository",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Harness {
    pub commit: Option<String>,
    pub server_build: Option<String>,
    pub fingerprint: Option<Fingerprint>,
    pub pieces: Option<BTreeMap<String, Option<Fingerprint>>>,
    pub untracked_folders: Vec<String>,
    pub unknown: Option<Unknown>,
}

pub fn short(commit: &str) -> &str {
    commit.get(..SHORT_COMMIT).unwrap_or(commit)
}

pub(crate) fn in_words(harness: &Harness) -> String {
    if let Some(why) = harness.unknown {
        return format!("unknown: {why}");
    }
    let pieces = harness.pieces.iter().flatten();
    let uncommitted: Vec<&str> = pieces
        .clone()
        .filter(|(_, fingerprint)| fingerprint.is_none())
        .map(|(name, _)| name.as_str())
        .collect();
    let mut words = match &harness.fingerprint {
        Some(fingerprint) => fingerprint.to_string(),
        None => String::from("not known whole"),
    };
    let known = pieces.count() - uncommitted.len();
    let commit = harness.commit.as_deref().map(short).unwrap_or_default();
    words.push_str(&format!(", {known} pieces as of commit {commit}"));
    if !uncommitted.is_empty() {
        words.push_str(&format!(
            ", unknown because they had uncommitted changes: {}",
            uncommitted.join(", ")
        ));
    }
    if !harness.untracked_folders.is_empty() {
        words.push_str(&format!(
            ", may have had more in the untracked {}",
            harness.untracked_folders.join(", ")
        ));
    }
    words
}

fn touches(uncommitted: &str, file: &str) -> bool {
    match uncommitted.strip_suffix(FOLDER_END) {
        None => uncommitted == file,
        Some(folder) => file
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with(FOLDER_END) || rest == ".rs"),
    }
}

impl Checkout {
    pub(crate) fn met(
        &self,
        start: Option<&Start>,
        server_build: Option<String>,
    ) -> anyhow::Result<Harness> {
        let mut harness = Harness {
            commit: start.and_then(|start| start.commit.clone()),
            server_build,
            fingerprint: None,
            pieces: None,
            untracked_folders: Vec::new(),
            unknown: None,
        };
        let (start, commit) = match (start, &harness.commit) {
            (None, _) => return Ok(harness.unknown_as(Unknown::StartNotRecorded)),
            (Some(start), _) if start.may_miss_some => {
                return Ok(harness.unknown_as(Unknown::MovedWhileItStarted));
            }
            (Some(_), None) => return Ok(harness.unknown_as(Unknown::NoCommitYet)),
            (Some(start), Some(commit)) => (start, commit),
        };
        let Some(at) = self.at(commit)? else {
            return Ok(harness.unknown_as(Unknown::CommitGone));
        };
        let mut pieces: BTreeMap<String, Option<Fingerprint>> = at
            .pieces
            .iter()
            .map(|(name, piece)| {
                let is_as_committed = !start
                    .uncommitted
                    .iter()
                    .any(|path| piece.made_of.iter().any(|file| touches(path, file)));
                (
                    name.clone(),
                    is_as_committed.then(|| piece.fingerprint.clone()),
                )
            })
            .collect();
        for path in &start.uncommitted {
            if path.ends_with(FOLDER_END) {
                harness.untracked_folders.push(path.clone());
            } else if let Some((name, _)) = self.reading().name_of(path, &at.files) {
                pieces.insert(name, None);
            }
        }
        if harness.untracked_folders.is_empty() {
            let every: Option<Vec<[String; 2]>> = pieces
                .iter()
                .map(|(name, known)| Some([name.clone(), known.as_ref()?.to_string()]))
                .collect();
            harness.fingerprint =
                every.map(|every| Fingerprint::over(every.iter().flatten().map(String::as_str)));
        }
        harness.pieces = Some(pieces);
        Ok(harness)
    }
}

impl Harness {
    fn may_have_had_untracked(&self, piece: &str) -> bool {
        self.untracked_folders
            .iter()
            .any(|folder| touches(folder, piece))
    }

    fn unknown_as(self, why: Unknown) -> Harness {
        Harness {
            unknown: Some(why),
            ..self
        }
    }
}
