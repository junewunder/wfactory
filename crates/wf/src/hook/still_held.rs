use lane::{FollowedWith, HasEnded, JobsOfSession, OwnerScope, SessionIds, StillRuns};
use machines::unit::State;
use tracker::Claim;

use super::{Answer, App, Event, Handler, Moment, StartedBy, StateDir};
use crate::commands::DATABASE_FILE;
use crate::hand::Hand;
use crate::jobs_heard::{JobsHeard, is_told_no_more};
use crate::session_server::{ServedAs, SessionServer, Stands};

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
    let ServedAs { servers, holder } = served_as(event, hand)?;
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
        &*os::job_runner(),
        held.as_ref(),
        |job| heard.contains(&job.id.0) || is_told_no_more(job, now),
        now,
    )?;
    let told = in_words(held.as_ref().map(|held| held_line(held, hand)), &jobs);
    jobs_heard.add(jobs.ended.iter().map(|ended| ended.job), now)?;
    Ok(told.map_or(Answer::Nothing, Answer::ForAgent))
}

fn served_as(event: &Event, hand: &Hand<'_>) -> anyhow::Result<ServedAs> {
    let noted = match event.app.session_process() {
        Some(app) => SessionServer::started_by(app, hand.state_dir)?,
        None => None,
    };
    let by_its_server = noted
        .filter(|server| server.stands() == Stands::Serves)
        .and_then(|server| server.served_as);
    Ok(by_its_server.unwrap_or_else(|| {
        let ids = SessionIds::of(|name| std::env::var(name).ok());
        let session = match event.app {
            App::ClaudeCode => Some(event.session.clone()),
            App::Codex => None,
        };
        ServedAs {
            servers: Vec::new(),
            holder: SessionIds { session, ..ids }.holder(),
        }
    }))
}

fn held_line(held: &Claim, hand: &Hand<'_>) -> String {
    let line = crate::mcp::holds_line(held);
    let tree = lane::work_tree(hand.state_dir, held.unit.id, held.attempt);
    match tree.is_dir() {
        true => format!("{line} Its work tree is {}.", tree.display()),
        false => format!("{line} It has no work tree yet."),
    }
}

fn in_words(held: Option<String>, jobs: &JobsOfSession) -> Option<String> {
    let mut lines: Vec<String> = held.into_iter().collect();
    lines.extend(jobs.running.iter().map(running_line));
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

fn running_line(
    StillRuns {
        name,
        job,
        since,
        followed_with,
    }: &StillRuns,
) -> String {
    match followed_with {
        FollowedWith::Job => format!(
            "This session's job {name} (job {job}) has been running since {since}: call job with id {job} to see how it is going."
        ),
        FollowedWith::RunCheck => format!(
            "The check {name} of this session's unit (job {job}) has been running since {since}: call run_check with check {name} to hear how it ends."
        ),
    }
}

#[cfg(test)]
mod tests {
    use jobs::JobId;
    use lane::{HasEnded, JobsOfSession};

    use super::{MOST_ENDED_TOLD, in_words};

    #[test]
    fn of_many_ended_jobs_the_latest_are_told_and_the_rest_counted() {
        let ended = (1..=10)
            .map(|id| HasEnded {
                job: JobId(id),
                how: format!("job {id} ended."),
            })
            .collect();
        let jobs = JobsOfSession {
            running: Vec::new(),
            ended,
        };
        let told = in_words(None, &jobs).unwrap();
        let lines: Vec<&str> = told.lines().collect();
        assert_eq!(lines.len(), MOST_ENDED_TOLD + 1, "{told}");
        assert!(lines[0].ends_with("job 3 ended."), "{told}");
        assert!(lines[MOST_ENDED_TOLD].starts_with("2 more jobs"), "{told}");
        assert_eq!(in_words(None, &JobsOfSession::default()), None);
    }
}
