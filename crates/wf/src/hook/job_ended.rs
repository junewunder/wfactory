use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use lane::{HasEnded, JOB_TOOL, LeftWaiting, OwnerScope, TAKE_TOOL};
use machines::unit::State;
use os::{JobRunner, READ_LIMITS, ReadLimits};

use super::kept::KeptForSession;
use super::still_held::served_as;
use super::{Answer, Event, Handler, Moment, StateDir};
use crate::commands::DATABASE_FILE;
use crate::hand::Hand;
use crate::jobs_heard::{JobsHeard, is_told_no_more};
use crate::session_server::ServedAs;

pub const NAME: &str = "a job of the session ended";
pub const HANDLER: Handler = Handler::WithStore(tell_the_agent);
const DIR: &str = "jobs-asked";
const ASKS_EVERY: SignedDuration = SignedDuration::from_secs(10);
const TRIES_IN_THE_TIME_LEFT: u32 = 5;
const TRIES_LEFT_TO_ASK_OF_A_JOB: u32 = 3;

pub fn concerns(event: &Event, state_dir: &StateDir) -> bool {
    event.step.is_none()
        && event.subagent.is_none()
        && !event.session.is_empty()
        && matches!(event.moment, Moment::AfterTool { .. })
        && state_dir
            .find()
            .is_ok_and(|state_dir| state_dir.join(DATABASE_FILE).exists())
}

fn tell_the_agent(event: &Event, hand: &mut Hand<'_>) -> anyhow::Result<Answer> {
    let patience = Patience::within(hand.time_left_to_answer());
    let runner = jobs::job_runner_read_within(patience.reads)?;
    tell_what_ended(event, hand, &runner, &patience)
}

struct Patience {
    reads: ReadLimits,
    asks_while_left: Duration,
}

impl Patience {
    fn within(left: Option<Duration>) -> Patience {
        match left.map(|left| left / TRIES_IN_THE_TIME_LEFT) {
            Some(each) => Patience {
                reads: ReadLimits::each(each),
                asks_while_left: each * TRIES_LEFT_TO_ASK_OF_A_JOB,
            },
            None => Patience {
                reads: READ_LIMITS,
                asks_while_left: Duration::ZERO,
            },
        }
    }

    fn has_time_for_a_job(&self, left: Option<Duration>) -> bool {
        left.is_none_or(|left| left > self.asks_while_left)
    }
}

fn tell_what_ended(
    event: &Event,
    hand: &mut Hand<'_>,
    runner: &JobRunner,
    patience: &Patience,
) -> anyhow::Result<Answer> {
    let now = hand.now();
    let ServedAs {
        servers, holder, ..
    } = served_as(event, hand.state_dir, hand.store)?;
    let scope = OwnerScope::new(
        hand.root.clone().unwrap_or_else(|| event.folder.clone()),
        hand.owner_jobs.clone(),
        holder,
    )
    .with_checks(hand.owner_checks.clone())
    .taking_over_from(servers);
    let held = match &scope.holder {
        Some(holder) => hand
            .tracker()
            .held_by(holder)?
            .into_iter()
            .find(|claim| claim.unit.state == State::Claimed),
        None => None,
    };
    let jobs_heard = JobsHeard::by_the_session_of(hand.state_dir, &scope);
    let heard = jobs_heard.read()?;
    let mut is_due = None;
    let state_dir = hand.state_dir;
    let answer_by = hand.answer_by;
    let time_left =
        || answer_by.map(|answer_by| answer_by.saturating_duration_since(os::call_began()));
    let may_ask = || {
        patience.has_time_for_a_job(time_left())
            && *is_due.get_or_insert_with(|| begins_to_ask(event, state_dir, now))
    };
    let jobs = scope.jobs_of_session_asking_when(
        hand.store,
        (&**runner, may_ask),
        held.as_ref(),
        |job| heard.contains(&job.id.0) || is_told_no_more(job, now),
        now,
    )?;
    if time_left().is_some_and(|left| left.is_zero()) {
        return Ok(Answer::Nothing);
    }
    let mut untold = jobs_heard.add(jobs.ended.iter().map(|ended| ended.job), now)?;
    let has_the_job_tool = hand.offers.follows_jobs_with_a_tool();
    let lines: Vec<String> = jobs
        .ended
        .iter()
        .filter(|ended| untold.remove(&ended.job))
        .map(|ended| line_on(ended, &jobs.left_waiting, has_the_job_tool))
        .collect();
    if lines.is_empty() {
        return Ok(Answer::Nothing);
    }
    Ok(Answer::ForAgent(lines.join("\n")))
}

fn begins_to_ask(event: &Event, state_dir: &std::path::Path, now: Timestamp) -> bool {
    let session = format!("{}.{}", event.app, event.session);
    let kept = KeptForSession::in_folder(state_dir, DIR, &session);
    let noted = kept.lock().and_then(|_locked| {
        let last: Option<Timestamp> = kept.read().unwrap_or_default();
        let since = last.map(|last| now.duration_since(last));
        if since.is_some_and(|since| (SignedDuration::ZERO..ASKS_EVERY).contains(&since)) {
            return Ok(false);
        }
        kept.write(&now, now)?;
        Ok(true)
    });
    noted.unwrap_or_else(|error| {
        tracing::warn!(name: "jobs_asked.not_kept", error = format!("{error:#}"), "jobs_asked.not_kept");
        false
    })
}

fn line_on(ended: &HasEnded, left_waiting: &[LeftWaiting], has_the_job_tool: bool) -> String {
    let HasEnded {
        job,
        how,
        is_shown_by_job_tool,
    } = ended;
    let next = match left_waiting.iter().find(|left| left.job == *job) {
        Some(LeftWaiting { unit, .. }) => format!(
            " Unit {unit} waited on it: call {TAKE_TOOL} with unit {unit} to go on with it, unless a lane took it first."
        ),
        None if has_the_job_tool && *is_shown_by_job_tool => {
            format!(" Call {JOB_TOOL} with id {job} to see how its output ends.")
        }
        None => String::new(),
    };
    format!("A job this session started has ended: {how}{next}")
}

#[cfg(test)]
mod tests;
