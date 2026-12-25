use std::collections::BTreeMap;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use lane::{
    CLAUDE_HOLDER_PREFIX, IssueQueue, ItsPullRequest, NamedIssue, PullRequestStands, SessionIds,
    held_by_a_session,
};
use machines::unit::{Event as Change, State};
use store::Store;
use tracker::{Tracker, Transition, Unit};

use super::kept::KeptForSession;
use super::{Answer, Event, Moment};
use crate::commands::DATABASE_FILE;
use crate::hand::Hand;

pub const ISSUE_NEWS: &str = "issue news";
const DIR: &str = "issues-told";
const LONGEST_REASON: usize = 300;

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
    let this_session = holders_of_this_session(event);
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
            let Some(says) = news_of(&store, &unit, &history, &this_session, hand.now())? else {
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

fn holders_of_this_session(event: &Event) -> Vec<String> {
    let by_its_server = SessionIds::of(|name| std::env::var(name).ok()).holder();
    std::iter::once(format!("{CLAUDE_HOLDER_PREFIX}{}", event.session))
        .chain(by_its_server)
        .collect()
}

fn news_of(
    store: &Store,
    unit: &Unit,
    history: &[Transition],
    this_session: &[String],
    now: Timestamp,
) -> anyhow::Result<Option<String>> {
    let Some(entered) = history.iter().rev().find(|step| step.from != step.to) else {
        return Ok(None);
    };
    let since = minute(entered.at);
    let held_here = unit
        .holder
        .as_ref()
        .is_some_and(|holder| this_session.contains(holder));
    if held_here {
        return Ok(None);
    }
    if let Some(its) = lane::its_pull_request(store, unit, now)?
        && let Some(says) = of_its_pull_request(&its, unit.state)
    {
        return Ok(Some(says));
    }
    let says = match unit.state {
        State::Queued | State::Parked | State::Dropped => return Ok(None),
        State::Claimed => {
            let Some(holder) = &unit.holder else {
                return Ok(None);
            };
            let held = history
                .iter()
                .find(|step| {
                    step.attempt == unit.attempt
                        && step.to == State::Claimed
                        && step.actor == *holder
                })
                .unwrap_or(entered);
            let since = minute(held.at);
            match tracker::lane_of_holder(holder) {
                Some(lane) => format!("lane {lane} has worked on it since {since}"),
                None if held_by_a_session(holder) => {
                    format!("another session has held it since {since}")
                }
                None => format!("{holder} has held it since {since}"),
            }
        }
        State::Parking | State::Dropping | State::Requeueing => {
            format!("its attempt was called off at {since} and is being stopped")
        }
        State::Waiting => format!(
            "work on it has been paused since {since}{}",
            reason(&entered.note)
        ),
        State::ReadyToLand => format!("its change is ready and has waited to land since {since}"),
        State::Landing | State::Recalling => {
            format!("its change has been landing since {since}")
        }
        State::Done => match tracker::landed_commit(store.sql()?, unit.id)? {
            Some(commit) => format!("landed at {since} as {}", crate::checks::short(&commit)),
            None if entered.event == Change::Land => format!("landed at {since}"),
            None => format!(
                "finished at {since} without landing a change{}",
                reason(&entered.note)
            ),
        },
        State::Stuck => format!("stuck since {since}{}", reason(&entered.note)),
    };
    Ok(Some(says))
}

fn of_its_pull_request(its: &ItsPullRequest, state: State) -> Option<String> {
    let number = its.number;
    match &its.stands {
        PullRequestStands::WaitsToLand { since } => Some(format!(
            "its change is ready in pull request #{number} and has waited to land since {}",
            minute(*since)
        )),
        PullRequestStands::Merged { commit } => Some(format!(
            "its change landed with pull request #{number} as {}",
            crate::checks::short(commit)
        )),
        PullRequestStands::Closed => Some(format!(
            "its pull request #{number} was closed without landing"
        )),
        PullRequestStands::SentBack => (state == State::Waiting).then(|| {
            format!("its pull request #{number} was sent back and waits for a lane to fix it")
        }),
    }
}

fn reason(note: &str) -> String {
    let note = crate::start::on_one_line(note);
    if note.is_empty() {
        String::new()
    } else {
        format!(": {}", crate::report::cut(&note, LONGEST_REASON))
    }
}

fn minute(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}
