use std::path::Path;
use std::time::Duration;

use os::{Apart, JobName};
use wf::hook::{Answer, App, Event, Handler, Moment, StateDir};
use wf::{Factory, Hand};

use crate::command::{SESSIONS, WRITE};
use crate::past_answers::past_answers;

pub const NAME: &str = "recaps";
pub const HANDLER: Handler = Handler::WithoutStore(write_apart);

const LONGEST_WRITING: Duration = Duration::from_mins(2);
const LONGEST_START_AT_A_STOP: Duration = Duration::from_secs(3);
const LONGEST_START_AT_THE_END: Duration = Duration::from_millis(900);
const PASSED_ON: [&str; 3] = ["HOME", "PATH", lane::CONFIG_DIR_VAR];
const LONGEST_SESSION_IN_A_NAME: usize = 64;

pub fn register_hook(factory: Factory) -> Factory {
    factory
        .on_hook_where(NAME, is_concerned_by, HANDLER)
        .past_answers_search_sessions(past_answers)
}

fn is_concerned_by(event: &Event, _: &StateDir) -> bool {
    let of_a_lane = event.step.is_some() || std::env::var_os(lane::WF_UNIT).is_some();
    matches!(event.moment, Moment::Stops { .. } | Moment::SessionEnds)
        && event.app == App::ClaudeCode
        && !of_a_lane
        && !event.session.is_empty()
}

fn write_apart(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let limit = match event.moment {
        Moment::Stops { .. } => LONGEST_START_AT_A_STOP,
        Moment::SessionEnds => LONGEST_START_AT_THE_END,
        _ => return Ok(Answer::Nothing),
    };
    if lane::forgotten_on_request(hand.state_dir(), &event.session).is_some() {
        return Ok(Answer::Nothing);
    }
    writer(event, hand)?.start(limit)?;
    Ok(Answer::Nothing)
}

fn writer(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Apart> {
    let state_dir = std::path::absolute(hand.state_dir())?;
    let words = |path: &Path| path.to_string_lossy().into_owned();
    let command = [
        words(&os::executable()?),
        String::from("--quiet"),
        String::from("--state-dir"),
        words(&state_dir),
        SESSIONS.to_owned(),
        WRITE.to_owned(),
        String::from("--"),
        event.session.clone(),
    ];
    Ok(Apart {
        name: name_for(&event.session, hand)?,
        command: command.into(),
        dir: hand.root().map_or(state_dir, Path::to_path_buf),
        env: PASSED_ON
            .into_iter()
            .filter_map(|key| Some((key.to_owned(), std::env::var(key).ok()?)))
            .collect(),
        passed_by_name: Vec::new(),
        time_limit: LONGEST_WRITING,
    })
}

fn name_for(session: &str, hand: &Hand<'_, ()>) -> Result<JobName, os::BadName> {
    let session: String = session
        .chars()
        .filter(|letter| letter.is_ascii_alphanumeric() || *letter == '-')
        .take(LONGEST_SESSION_IN_A_NAME)
        .collect();
    let session = session.to_ascii_lowercase();
    let now = hand.now().as_microsecond();
    JobName::new(format!("recap-of-{session}-{now}"))
}
