use std::collections::BTreeSet;
use std::path::Path;

use jobs::JobId;
use lane::{FollowedWith, HasEnded, JobsOfSession, LeftWaiting, OwnerScope, SessionIds, StillRuns};
use machines::unit::State;
use store::Store;
use tracker::Claim;

use super::{Answer, App, Event, Handler, Moment, StartedBy, StateDir};
use crate::commands::DATABASE_FILE;
use crate::hand::Hand;
use crate::jobs_heard::{JobsHeard, is_told_no_more};
use crate::session_server::ServedAs;

pub const NAME: &str = "what the session still holds";
pub const HANDLER: Handler = Handler::WithStore(tell_the_agent);
const MOST_ENDED_TOLD: usize = 8;

pub fn concerns(event: &Event, state_dir: &StateDir) -> bool {
    event.step.is_none()
        && matches!(
            event.moment,
            Moment::SessionStarts(StartedBy::Compacted | StartedBy::Resumed)
        )
        && state_dir
            .find()
            .is_ok_and(|state_dir| state_dir.join(DATABASE_FILE).exists())
}

fn tell_the_agent(event: &Event, hand: &mut Hand<'_>) -> anyhow::Result<Answer> {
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
    let jobs = scope.jobs_of_session(
        hand.store,
        &*jobs::job_runner()?,
        held.as_ref(),
        |job| heard.contains(&job.id.0) || is_told_no_more(job, now),
        now,
    )?;
    let waits = Waits {
        with_the_job_tool: hand.offers.follows_jobs_with_a_tool(),
        command: &|job| command_that_waits(hand, job),
    };
    let told = in_words(
        held.as_ref().map(|held| held_line(held, hand)),
        &jobs,
        &waits,
    );
    jobs_heard.add(jobs.ended.iter().map(|ended| ended.job), now)?;
    Ok(told.map_or(Answer::Nothing, Answer::ForAgent))
}

pub fn served_as(event: &Event, state_dir: &Path, store: &Store) -> anyhow::Result<ServedAs> {
    let by_its_server = match event.app.session_process() {
        Some(app) => ServedAs::to_the_app(app, state_dir)?,
        None => None,
    };
    let servers = match by_its_server {
        Some(served) if served.waits_for_a_call_to_name_it && event.app == App::Codex => {
            served.servers
        }
        Some(served) => return Ok(served),
        None => Vec::new(),
    };
    let ids = SessionIds::on_record(store.sql()?, &event.app.to_string(), &event.session)?;
    let session = match event.app {
        App::ClaudeCode => Some(event.session.clone()),
        App::Codex | App::Copilot | App::Cursor | App::Gemini => None,
    };
    Ok(ServedAs {
        servers,
        holder: SessionIds { session, ..ids }.holder(),
        waits_for_a_call_to_name_it: false,
    })
}

fn held_line(held: &Claim, hand: &Hand<'_>) -> String {
    let line = crate::mcp::holds_line(held);
    let tree = lane::work_tree(hand.state_dir, held.unit.id, held.attempt);
    match tree.is_dir() {
        true => format!("{line} Its work tree is {}.", tree.display()),
        false => format!("{line} It has no work tree yet."),
    }
}

struct Waits<'a> {
    with_the_job_tool: bool,
    command: &'a dyn Fn(JobId) -> String,
}

fn command_that_waits(hand: &Hand<'_>, job: JobId) -> String {
    let wf = crate::job::quiet_command(&hand.offers.factory, hand.state_dir);
    lane::background_wait(&wf, &BTreeSet::from([job]))
}

fn in_words(held: Option<String>, jobs: &JobsOfSession, waits: &Waits<'_>) -> Option<String> {
    let mut lines: Vec<String> = held.into_iter().collect();
    lines.extend(
        jobs.left_waiting
            .iter()
            .map(|left| left_waiting_line(left, waits)),
    );
    lines.extend(jobs.running.iter().map(|runs| running_line(runs, waits)));
    let earlier = jobs.ended.len().saturating_sub(MOST_ENDED_TOLD);
    lines.extend(
        jobs.ended
            .iter()
            .skip(earlier)
            .map(|HasEnded { how, .. }| format!("Ended since you last heard of it: {how}")),
    );
    if earlier > 0 {
        lines.push(format!(
            "{earlier} more jobs of this session ended before those."
        ));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn left_waiting_line(
    LeftWaiting {
        unit,
        title,
        name,
        job,
        still_runs_since,
    }: &LeftWaiting,
    waits: &Waits<'_>,
) -> String {
    let take = format!("call take with unit {unit} to go on with it, unless a lane took it first");
    match still_runs_since {
        Some(since) => format!(
            "Unit {unit} ({title}), which this session no longer holds, waits on the job {name} (job {job}) that this session started, running since {since}. Once that job has ended, {take}. To be woken when it ends, run this command in the background: `{}`.",
            (waits.command)(*job)
        ),
        None => format!(
            "Unit {unit} ({title}), which this session no longer holds, waited on the job {name} (job {job}) that this session started, and that job has ended: {take}."
        ),
    }
}

fn running_line(
    StillRuns {
        name,
        job,
        since,
        followed_with,
        dir,
    }: &StillRuns,
    waits: &Waits<'_>,
) -> String {
    match followed_with {
        FollowedWith::Job
        | FollowedWith::RunOwnersCheck
        | FollowedWith::RunOwnersCheckOnATarget
            if waits.with_the_job_tool =>
        {
            format!(
                "This session's job {name} (job {job}) has been running since {since}: call job with id {job} to see how it is going."
            )
        }
        FollowedWith::Job => format!(
            "This session's job {name} (job {job}) has been running since {since}. To be woken when it ends, run this command in the background: `{}`.",
            (waits.command)(*job)
        ),
        FollowedWith::RunOwnersCheck => format!(
            "This session's check {name} (job {job}) has been running since {since}: call run_check with check {name} and directory {} to hear how it ends.",
            dir.display()
        ),
        FollowedWith::RunOwnersCheckOnATarget => format!(
            "This session's check on a target alone, {name} (job {job}), has been running since {since}: call run_check with that check, the target it was started with and directory {} to hear how it ends.",
            dir.display()
        ),
        FollowedWith::RunUnitsCheck => format!(
            "The check {name} of this session's unit (job {job}) has been running since {since}: call run_check with check {name} to hear how it ends."
        ),
    }
}

#[cfg(test)]
mod tests {
    use jobs::JobId;
    use lane::{HasEnded, JobsOfSession};

    use super::{MOST_ENDED_TOLD, Waits, in_words};

    const WAITS: Waits<'_> = Waits {
        with_the_job_tool: true,
        command: &|job| format!("wait {job}"),
    };

    #[test]
    fn of_many_ended_jobs_the_latest_are_told_and_the_rest_counted() {
        let ended = (1..=10)
            .map(|id| HasEnded {
                job: JobId(id),
                how: format!("job {id} ended."),
                is_shown_by_job_tool: true,
            })
            .collect();
        let jobs = JobsOfSession {
            ended,
            ..JobsOfSession::default()
        };
        let told = in_words(None, &jobs, &WAITS).unwrap();
        let lines: Vec<&str> = told.lines().collect();
        assert_eq!(lines.len(), MOST_ENDED_TOLD + 1, "{told}");
        assert!(lines[0].ends_with("job 3 ended."), "{told}");
        assert!(lines[MOST_ENDED_TOLD].starts_with("2 more jobs"), "{told}");
        assert_eq!(in_words(None, &JobsOfSession::default(), &WAITS), None);
    }
}
