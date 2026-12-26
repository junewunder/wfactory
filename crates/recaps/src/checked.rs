mod order;
mod report;
mod view;

use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;

use anyhow::Context;
use facts::{Facts, Sessions, Source};
use jiff::Timestamp;
use wf::hook::App;

use self::order::{Checkouts, Order};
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

fn since(sessions: &Sessions, since: Timestamp) -> anyhow::Result<Report> {
    let checkouts = Checkouts::new(sessions.work_trees());
    let every = sessions.since(Some(since))?.sessions;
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
            if facts.edits != Some(0) {
                let why = match facts.read_from {
                    Source::Log => WhyUnknown::OnlyInTheLog,
                    Source::DeletedTranscript => WhyUnknown::TranscriptDeleted,
                    Source::Transcript if facts.app == App::Codex.to_string() => {
                        WhyUnknown::HistoryOfCodex
                    }
                    Source::Transcript => WhyUnknown::InAFolderNotGiven,
                };
                found.push(session_of(facts, Err(why)));
            }
            continue;
        };
        let evidence = File::open(transcript)
            .and_then(|file| {
                Evidence::read_without_subagents(BufReader::new(file), sessions.named_checks())
            })
            .with_context(|| format!("cannot read the transcript {}", transcript.display()))?;
        let order = order::of(&evidence, sessions.named_checks(), &checkouts);
        if let Some(order) = as_far_as_understood(order, &facts) {
            found.push(session_of(facts, order));
        }
    }
    Ok(Report::of(found))
}
