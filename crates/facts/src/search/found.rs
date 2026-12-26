use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use lane::{Forgotten, SessionIds};
use serde::Serialize;

use super::asked::{Asked, Matched, Rank, cut_to};
use super::commits::Repository;
use super::indexed::{Indexed, bring_up_to_date};
use super::kept::Index;
use super::near::Near;
use crate::kept::{Worked, units_of_sessions};
use crate::past::Of;
use crate::reading::CLAUDE_CODE;
use crate::sessions::{OpenedTranscripts, Sessions};

const LONGEST_REQUEST: usize = 80;
const MOST_SHOWN: usize = 10;
const RESUMES: [&str; 2] = ["claude", "--resume"];

#[derive(Debug, Serialize)]
pub struct Match {
    pub session: String,
    pub app: &'static str,
    pub first_event: Option<Timestamp>,
    pub last_event: Option<Timestamp>,
    pub request: Option<String>,
    pub matched: Vec<Matched>,
    pub text_is_gone: bool,
    pub folder: Option<PathBuf>,
    pub folder_is_gone: bool,
    pub resume: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct Transcripts {
    pub read: usize,
    pub known: usize,
    pub could_not_be_read: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Found {
    pub sessions: Vec<Match>,
    pub transcripts: Transcripts,
}

fn resume(session: &str, folder: Option<&Path>) -> String {
    let resumes = RESUMES.map(str::to_owned).into_iter();
    let resumes: Vec<String> = resumes.chain([session.to_owned()]).collect();
    let resumes = lane::shell_join(&resumes);
    match folder {
        Some(folder) => {
            let enters = [String::from("cd"), folder.display().to_string()];
            format!("{} && {resumes}", lane::shell_join(&enters))
        }
        None => resumes,
    }
}

impl Match {
    fn of(indexed: Indexed, matched: Vec<Matched>, units: &[Worked], near: &Near) -> Match {
        let request = indexed
            .typed
            .first()
            .or(units.first().map(|unit| &unit.title))
            .map(|request| cut_to(&near.hide(request), 0, LONGEST_REQUEST));
        let text_is_gone = !indexed.own.exists();
        let folder = indexed.folder.as_deref();
        Match {
            app: CLAUDE_CODE,
            first_event: indexed.first,
            last_event: indexed.last,
            request,
            matched: matched
                .into_iter()
                .map(|matched| Matched {
                    line: near.hide(&matched.line),
                    ..matched
                })
                .collect(),
            text_is_gone,
            resume: (!text_is_gone).then(|| resume(&indexed.session, folder)),
            folder_is_gone: folder.is_some_and(|folder| !folder.is_dir()),
            folder: indexed.folder,
            session: indexed.session,
        }
    }

    fn in_words(&self) -> String {
        let at = self.last_event.map_or_else(
            || String::from("at an unknown time"),
            |at| format!("{at:.0}"),
        );
        let request = self
            .request
            .as_deref()
            .unwrap_or("nothing typed by a person");
        let mut lines = vec![format!("{at}  {request}")];
        lines.extend(
            self.matched
                .iter()
                .map(|matched| format!("  {}: {}", matched.place.in_words(), matched.line)),
        );
        lines.push(format!("  session {}", self.session));
        lines.push(match &self.resume {
            None => String::from(
                "  its text is gone: the app's transcript was deleted, so it cannot be resumed and only the index still holds this",
            ),
            Some(resume) if self.folder_is_gone => {
                format!("  resume, once its folder is there again: {resume}")
            }
            Some(resume) => format!("  resume: {resume}"),
        });
        lines.join("\n")
    }
}

impl Found {
    pub fn in_words(&self) -> String {
        let mut parts: Vec<String> = self
            .sessions
            .iter()
            .take(MOST_SHOWN)
            .map(Match::in_words)
            .collect();
        if parts.is_empty() {
            parts.push(String::from(
                "no session matches. Looked in what a person typed, the agent's last message of each turn, the names of files changed by edit tools and the subjects of commits, not in what a session read or what a command printed",
            ));
        }
        let more = self.sessions.len().saturating_sub(MOST_SHOWN);
        if more > 0 {
            parts.push(format!(
                "{more} more match: another word puts those with every word first, and facts find --json lists all"
            ));
        }
        let Transcripts {
            read,
            known,
            could_not_be_read,
        } = &self.transcripts;
        let mut read = format!(
            "opened {read} of {known} transcripts: only those that are new or grew since the last search"
        );
        for error in could_not_be_read {
            read.push_str(&format!("\nleft out: {error}"));
        }
        parts.push(read);
        parts.join("\n\n")
    }
}

fn to_look_at(
    sessions: &Sessions,
    known: &BTreeMap<String, Indexed>,
) -> anyhow::Result<BTreeMap<String, OpenedTranscripts>> {
    let mut transcripts: BTreeMap<String, OpenedTranscripts> = sessions
        .found(|_| true)?
        .into_iter()
        .map(|found| (found.session.clone(), found))
        .collect();
    for (session, indexed) in known {
        if !transcripts.contains_key(session) && indexed.own.is_file() {
            let found = OpenedTranscripts::at(session, &indexed.own)?;
            transcripts.insert(session.clone(), found);
        }
    }
    Ok(transcripts)
}

fn up_to_date(
    sessions: &Sessions,
    (root, state_dir): (&Path, &Path),
    near: &mut Near,
    is_left_out: impl Fn(&str) -> bool,
) -> anyhow::Result<(Vec<Indexed>, Transcripts)> {
    let index = Index::open(state_dir)?;
    let forgotten = Forgotten::read(state_dir)?;
    let mut known = index.every()?;
    let mut to_look_at = to_look_at(sessions, &known)?;
    to_look_at.retain(|session, _| !forgotten.has(session) && !is_left_out(session));
    known.retain(|session, _| !forgotten.has(session) && !is_left_out(session));
    let repository = Repository::at(root);
    let mut transcripts = Transcripts::default();
    for (session, found) in &to_look_at {
        transcripts.known += found.files().count();
        let before = known.remove(session);
        let has_typed_words = sessions.whose(session) == Of::SomeoneOpened;
        match bring_up_to_date(before.clone(), found, has_typed_words, near, &repository) {
            Ok(now) => {
                if now.transcripts > 0 {
                    index.keep(&now.indexed)?;
                    transcripts.read += now.transcripts;
                }
                known.insert(session.clone(), now.indexed);
            }
            Err(error) => {
                transcripts.could_not_be_read.push(format!("{error:#}"));
                known.extend(before.map(|before| (session.clone(), before)));
            }
        }
    }
    if transcripts.read > 0 {
        tracing::info!(
            name: "search_index.grew",
            read = transcripts.read,
            known = transcripts.known,
            sessions = known.len(),
            "search_index.grew"
        );
    }
    Ok((known.into_values().collect(), transcripts))
}

pub fn find(
    asked: &Asked,
    sessions: &Sessions,
    root: &Path,
    state_dir: &Path,
) -> anyhow::Result<Found> {
    let asks = SessionIds::of(|name| std::env::var(name).ok()).session;
    let mut near = Near::to(root);
    let (indexed, transcripts) = up_to_date(sessions, (root, state_dir), &mut near, |session| {
        asks.as_deref() == Some(session)
    })?;
    let units = units_of_sessions(state_dir)?;
    let mut found: Vec<(Rank, Match)> = indexed
        .into_iter()
        .filter_map(|indexed| {
            let units = units.get(&indexed.session).map_or(&[][..], Vec::as_slice);
            let (rank, matched) = asked.look_in(&indexed, units)?;
            Some((rank, Match::of(indexed, matched, units, &near)))
        })
        .collect();
    found.sort_by(|(one, _), (other, _)| other.cmp(one));
    Ok(Found {
        sessions: found.into_iter().map(|(_, result)| result).collect(),
        transcripts,
    })
}
