mod order;
mod report;
mod view;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;

use anyhow::Context;
use facts::{Checkouts, Ended, Facts, Sessions, Source};
use jiff::Timestamp;
use wf::hook::App;

use self::order::{AfterTheLastEdit, Order};
use self::report::{Report, Session, WhyUnknown};
use crate::evidence::Evidence;

pub use self::view::CHECKS;

fn session_of(facts: Facts, order: Result<Order, WhyUnknown>) -> Session {
    Session {
        session: facts.session,
        started_by: facts.started_by,
        last_event: facts.last_event,
        ended: facts.ended,
        order,
    }
}

fn as_far_as_understood(
    order: Option<Result<Order, WhyUnknown>>,
    facts: &Facts,
) -> Option<Result<Order, WhyUnknown>> {
    let what_it_did_is_unknown = facts.edits.is_none() || facts.checks.is_none();
    match order {
        Some(Err(why)) => Some(Err(why)),
        _ if what_it_did_is_unknown => Some(Err(WhyUnknown::NotUnderstood)),
        Some(Ok(_)) if facts.ended.is_none() => Some(Err(WhyUnknown::NotUnderstood)),
        order => order,
    }
}

pub struct LeftWork {
    pub unchecked: Result<bool, &'static str>,
    pub place: Option<String>,
}

struct Read {
    facts: Facts,
    order: Option<Result<Order, WhyUnknown>>,
    place: Option<String>,
}

const EDITED_NOTHING: &str = "it edited no file of the checkout";
const NOT_STOPPED: &str = "it still works, or was cut off in the middle of a turn";
const NO_PLACE: &str = "no edit";

fn read_each(sessions: &Sessions, every: Vec<Facts>) -> anyhow::Result<Vec<Read>> {
    let checkouts = Checkouts::new(sessions.work_trees());
    let wanted: BTreeSet<&str> = every
        .iter()
        .filter(|facts| facts.read_from == Source::Transcript)
        .map(|facts| facts.session.as_str())
        .collect();
    let transcripts: HashMap<String, PathBuf> = sessions
        .transcripts_of(&wanted)?
        .into_iter()
        .map(|opened| (opened.session, opened.own))
        .collect();
    let mut found = Vec::new();
    for facts in every {
        let Some(transcript) = transcripts.get(&facts.session) else {
            let why = match facts.read_from {
                Source::Log => WhyUnknown::OnlyInTheLog,
                Source::DeletedTranscript => WhyUnknown::TranscriptDeleted,
                Source::Transcript if facts.app == App::Codex.to_string() => {
                    WhyUnknown::HistoryOfCodex
                }
                Source::Transcript => WhyUnknown::InAFolderNotGiven,
            };
            found.push(Read {
                order: (facts.edits != Some(0)).then_some(Err(why)),
                place: (facts.edits == Some(0)).then(|| NO_PLACE.to_owned()),
                facts,
            });
            continue;
        };
        let evidence = File::open(transcript)
            .and_then(|file| {
                Evidence::read_without_subagents(BufReader::new(file), sessions.named_checks())
            })
            .with_context(|| format!("cannot read the transcript {}", transcript.display()))?;
        let order = order::of(&evidence, sessions.named_checks(), &checkouts);
        let place = order::place_of_most_edits(&evidence, sessions.named_checks(), &checkouts);
        found.push(Read {
            order: as_far_as_understood(order, &facts),
            place: match place {
                None if evidence.unread_lines > 0 || facts.edits.is_none() => None,
                None => Some(NO_PLACE.to_owned()),
                place => place,
            },
            facts,
        });
    }
    Ok(found)
}

pub fn left_by(
    sessions: &Sessions,
    every: Vec<Facts>,
) -> anyhow::Result<BTreeMap<String, LeftWork>> {
    Ok(read_each(sessions, every)?
        .into_iter()
        .map(
            |Read {
                 facts,
                 order,
                 place,
             }| {
                let unchecked = match order {
                    None => Err(EDITED_NOTHING),
                    Some(Err(why)) => Err(why.in_words()),
                    Some(Ok(_)) if facts.ended == Some(Ended::StillOpen) => Err(NOT_STOPPED),
                    Some(Ok(order)) => Ok(order.after_the_last_edit == AfterTheLastEdit::Unchecked),
                };
                (facts.session, LeftWork { unchecked, place })
            },
        )
        .collect())
}

fn since(sessions: &Sessions, since: Timestamp) -> anyhow::Result<Report> {
    let every = sessions.since(Some(since))?.sessions;
    let found = read_each(sessions, every)?
        .into_iter()
        .filter_map(|read| Some(session_of(read.facts, read.order?)))
        .collect();
    Ok(Report::of(found))
}
