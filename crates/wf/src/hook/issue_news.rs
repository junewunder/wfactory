use std::collections::BTreeMap;

use jiff::Timestamp;
use lane::{IssueQueue, NamedIssue};
use machines::unit::State;
use store::Store;
use tracker::{Tracker, Transition, Unit};

use super::kept::KeptForSession;
use super::{Answer, Event, Moment};
use crate::commands::DATABASE_FILE;
use crate::hand::Hand;
use crate::unit_stands::{self, AskingSession};

pub const ISSUE_NEWS: &str = "issue news";
const DIR: &str = "issues-told";

type LastTold = BTreeMap<String, String>;

pub fn issues_a_person_named(event: &Event) -> Vec<NamedIssue> {
    match &event.moment {
        Moment::PromptSent { prompt } if event.step.is_none() => lane::issues_named_in(prompt),
        _ => Vec::new(),
    }
}

pub fn told(
    event: &Event,
    named: &[NamedIssue],
    queues: &[IssueQueue],
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Answer> {
    let mut store = Store::open_to_read(&hand.state_dir().join(DATABASE_FILE))?;
    let kept = KeptForSession::in_folder(hand.state_dir(), DIR, &event.session);
    let mut last_told: LastTold = kept.read().unwrap_or_else(|error| {
        tracing::warn!(name: "issue_news.told_unread", error = format!("{error:#}"), "issue_news.told_unread");
        LastTold::new()
    });
    let asking = AskingSession::of(event);
    let mut lines = Vec::new();
    for queue in queues {
        let repo = (queue.repository)(hand.root()?).map_err(anyhow::Error::msg)?;
        for issue in named.iter().filter(|issue| issue.is_in(&repo)) {
            let key = lane::issue_key(&repo, issue.number);
            let Some(id) = lane::unit_with_key(&store, &key)? else {
                continue;
            };
            let (unit, history) = Tracker::new(&mut store).show(id)?;
            if unit.kind != queue.kind {
                continue;
            }
            let Some(says) = news_of(&store, &unit, &history, &asking, hand.now())? else {
                continue;
            };
            if last_told.insert(key, says.clone()).as_ref() == Some(&says) {
                continue;
            }
            tracing::info!(
                name: "issue_news.told",
                issue = issue.number,
                about = unit.id.0,
                state = %unit.state,
                "issue_news.told"
            );
            let branch = tracker::branch_of(store.sql()?, unit.id)?;
            lines.push(format!(
                "Issue #{}: {says} (unit {}, branch {branch}).",
                issue.number, unit.id
            ));
        }
    }
    if lines.is_empty() {
        return Ok(Answer::Nothing);
    }
    let written = kept
        .lock()
        .and_then(|_locked| kept.write(&last_told, hand.now()));
    if let Err(error) = written {
        tracing::warn!(name: "issue_news.told_not_kept", error = format!("{error:#}"), "issue_news.told_not_kept");
    }
    Ok(Answer::ForAgent(lines.join("\n")))
}

fn news_of(
    store: &Store,
    unit: &Unit,
    history: &[Transition],
    asking: &AskingSession,
    now: Timestamp,
) -> anyhow::Result<Option<String>> {
    let is_no_news = matches!(unit.state, State::Queued | State::Parked | State::Dropped);
    if is_no_news || asking.works_on(store, unit)? {
        return Ok(None);
    }
    Ok(Some(unit_stands::of(store, unit, history, now)?.says))
}
