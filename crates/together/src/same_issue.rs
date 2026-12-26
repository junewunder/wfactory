use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use lane::issues_named_in;
use machines::opened_session::State;
use tracker::{AlsoNamed, OpenedSession};
use wf::hook::{Answer, Event, Handler, StateDir};
use wf::{Factory, Hand};

use crate::note::{Note, Notes, Session, Whose};
use crate::typed_in;

pub const SAME_ISSUE: &str = "sessions on the same issue";
const ENDED_WITHIN: SignedDuration = SignedDuration::from_hours(24);
const NO_REPOSITORY_ON_GITHUB: &str = "";

pub fn register_same_issue(factory: Factory) -> Factory {
    crate::register(factory).on_hook_where(
        SAME_ISSUE,
        names_an_issue,
        Handler::WithStore(tell_of_the_others),
    )
}

fn names_an_issue(event: &Event, _: &StateDir) -> bool {
    typed_in(event).is_some_and(|prompt| !issues_named_in(prompt).is_empty())
}

fn named_here(prompt: &str, root: Option<&Path>) -> Vec<u32> {
    let repository = root
        .and_then(|root| lane::github_repository(root).ok())
        .unwrap_or_else(|| NO_REPOSITORY_ON_GITHUB.to_owned());
    let numbers: BTreeSet<u32> = issues_named_in(prompt)
        .iter()
        .filter(|issue| issue.is_in(&repository))
        .filter_map(|issue| u32::try_from(issue.number).ok())
        .collect();
    numbers.into_iter().collect()
}

struct Work {
    files: usize,
    work_tree: String,
    last_at: Timestamp,
}

impl Work {
    fn since(since: Timestamp, note: &Note) -> Option<Work> {
        let its: Vec<_> = note
            .changed
            .iter()
            .filter(|changed| changed.whose == Whose::Its && changed.at >= since)
            .collect();
        let last = its.iter().max_by_key(|changed| changed.at)?;
        let files: BTreeSet<_> = its.iter().map(|changed| changed.file()).collect();
        Some(Work {
            files: files.len(),
            work_tree: last.work_tree.display().to_string(),
            last_at: last.at,
        })
    }
}

struct Other {
    session: OpenedSession,
    issues: Vec<u32>,
    work: Work,
}

impl Other {
    fn that_worked(named: Vec<AlsoNamed>, notes: &Notes) -> anyhow::Result<Vec<Other>> {
        let mut by_session: BTreeMap<i64, Vec<AlsoNamed>> = BTreeMap::new();
        for also in named {
            by_session.entry(also.session.id.0).or_default().push(also);
        }
        let mut others = Vec::new();
        for named in by_session.into_values() {
            let Some(OpenedSession { app, session, .. }) = named.first().map(|also| &also.session)
            else {
                continue;
            };
            let session = Session {
                app: app.clone(),
                id: session.clone(),
            };
            if let Some(note) = notes.of(&session)? {
                others.extend(Other::of(named, &note));
            }
        }
        Ok(others)
    }

    fn of(named: Vec<AlsoNamed>, note: &Note) -> Option<Other> {
        let worked: Vec<(AlsoNamed, Work)> = named
            .into_iter()
            .filter_map(|also| Work::since(also.since, note).map(|work| (also, work)))
            .collect();
        let issues = worked.iter().map(|(also, _)| also.issue).collect();
        let (first, work) = worked.into_iter().min_by_key(|(also, _)| also.since)?;
        Some(Other {
            session: first.session,
            issues,
            work,
        })
    }

    fn line(&self, now: Timestamp) -> String {
        let OpenedSession {
            app,
            session,
            seen_at,
            ..
        } = &self.session;
        let Work {
            files,
            work_tree,
            last_at,
        } = &self.work;
        let issues: Vec<String> = self.issues.iter().map(|n| format!("#{n}")).collect();
        let files = match files {
            1 => String::from("1 file"),
            files => format!("{files} files"),
        };
        format!(
            "Another session here was asked about {} and has changed {files} since, in {work_tree}: {app} session {session}, which {} and last did something {}.",
            issues.join(" and "),
            Stands::of(&self.session).in_words(),
            ago(now.duration_since(*last_at.max(seen_at)))
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stands {
    Open,
    MayBeOpen,
    Ended,
}

impl Stands {
    fn of(session: &OpenedSession) -> Stands {
        match (session.state, session.process) {
            (State::Open, Some(process)) if process.still_runs() => Stands::Open,
            (State::Open, None) => Stands::MayBeOpen,
            _ => Stands::Ended,
        }
    }

    fn in_words(self) -> &'static str {
        match self {
            Stands::Open => "is open",
            Stands::MayBeOpen => "may still be open",
            Stands::Ended => "has ended",
        }
    }
}

fn is_open_or_ended_lately(session: &OpenedSession, now: Timestamp) -> bool {
    let last_known = session.ended_at.unwrap_or(session.seen_at);
    Stands::of(session) == Stands::Open || now.duration_since(last_known) <= ENDED_WITHIN
}

fn ago(since: SignedDuration) -> String {
    match since.as_mins() {
        ..1 => String::from("less than a minute ago"),
        minutes => format!("{:#} ago", SignedDuration::from_mins(minutes)),
    }
}

fn tell_of_the_others(event: &Event, hand: &mut Hand<'_>) -> anyhow::Result<Answer> {
    let Some(prompt) = typed_in(event) else {
        return Ok(Answer::Nothing);
    };
    let issues = named_here(prompt, hand.root().ok());
    if issues.is_empty() {
        return Ok(Answer::Nothing);
    }
    let Some(this) = hand.opened_session(event)? else {
        return Ok(Answer::Nothing);
    };
    let now = hand.now();
    hand.tracker().keep_issues_named_in(this, &issues, now)?;
    let mut named = Vec::new();
    for issue in issues {
        named.extend(hand.tracker().untold_sessions_that_named(issue, this)?);
    }
    named.retain(|other| is_open_or_ended_lately(&other.session, now));
    let others = Other::that_worked(named, &Notes::in_state(hand.state_dir()))?;
    if others.is_empty() {
        return Ok(Answer::Nothing);
    }
    let told: Vec<_> = others
        .iter()
        .flat_map(|other| other.issues.iter().map(|issue| (other.session.id, *issue)))
        .collect();
    hand.tracker().keep_told_of(this, &told, now)?;
    let lines: Vec<String> = others.iter().map(|other| other.line(now)).collect();
    Ok(Answer::ForAgent(lines.join("\n")))
}
