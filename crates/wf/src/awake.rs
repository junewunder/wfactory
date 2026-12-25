use std::io;
use std::path::Path;

use serde::Serialize;

use crate::logging::log_path;
use crate::status::LaneLine;

const NOT_HELD_EVENT: &str = "awake.not_held";
const NOT_NEEDED_EVENT: &str = "awake.not_needed";

pub fn stay_awake(why: &str) -> Option<os::Awake> {
    let asked = os::stay_awake(why);
    log_asked(
        &asked,
        why,
        jobs::job_runner()
            .ok()
            .and_then(|runner| runner.job_of_process(std::process::id()))
            .as_ref(),
    );
    asked.ok()
}

pub(crate) fn log_asked(asked: &io::Result<os::Awake>, why: &str, job: Option<&os::JobName>) {
    let job = job.map(os::JobName::as_str);
    match asked {
        Ok(os::Awake::Held(_)) => {}
        Ok(os::Awake::CannotSleep) => tracing::info!(
            name: NOT_NEEDED_EVENT,
            why,
            job,
            means = format!("{} is masked, so this machine cannot sleep", os::SLEEP_TARGET),
            "awake.not_needed"
        ),
        Err(error) => tracing::warn!(
            name: NOT_HELD_EVENT,
            why,
            job,
            means = "the machine may sleep",
            error = %error,
            "awake.not_held"
        ),
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MaySleep {
    pub lane: String,
    pub why: String,
    pub fixes: [String; 2],
}

fn fixes() -> [String; 2] {
    [
        String::from(
            "log in at the desktop, then run down and, once the lanes and landers have ended, up, so they ask again",
        ),
        format!(
            "mask the sleep target, so the machine cannot sleep: sudo systemctl mask {}",
            os::SLEEP_TARGET
        ),
    ]
}

pub fn may_sleep<'a>(
    state_dir: &Path,
    members: impl Iterator<Item = &'a LaneLine>,
    sleep_is_masked: impl FnOnce() -> bool,
) -> Result<Vec<MaySleep>, String> {
    let running: Vec<(&str, &str)> = members
        .filter(|member| member.running)
        .filter_map(|member| Some((member.lane.as_str(), member.job.as_deref()?)))
        .collect();
    let log = log_path(state_dir);
    if running.is_empty() || !log.exists() {
        return Ok(Vec::new());
    }
    let events = logdb::Reader::open(&log, None)
        .and_then(|reader| {
            reader.events(&logdb::Filter {
                name: Some(NOT_HELD_EVENT.to_owned()),
                limit: u32::MAX,
                ..logdb::Filter::default()
            })
        })
        .map_err(|error| format!("cannot read the log at {}: {error}", log.display()))?;
    let affected: Vec<MaySleep> = running
        .into_iter()
        .filter_map(|(lane, job)| {
            let refused = events
                .iter()
                .rfind(|event| event.fields["job"].as_str() == Some(job))?;
            Some(MaySleep {
                lane: lane.to_owned(),
                why: refused.fields["error"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                fixes: fixes(),
            })
        })
        .collect();
    if affected.is_empty() || sleep_is_masked() {
        return Ok(Vec::new());
    }
    Ok(affected)
}

pub fn human(affected: &[MaySleep], text: &mut String) {
    let mut reasons: Vec<(&str, Vec<&str>)> = Vec::new();
    for one in affected {
        match reasons.iter_mut().find(|(why, _)| *why == one.why) {
            Some((_, lanes)) => lanes.push(&one.lane),
            None => reasons.push((&one.why, vec![&one.lane])),
        }
    }
    for (why, lanes) in reasons {
        text.push_str(&format!(
            "the machine may sleep under {}, which could not keep it awake: {why}\n",
            lanes.join(", ")
        ));
    }
    if let Some(first) = affected.first() {
        text.push_str(&format!(
            "  to fix it, either {}\n",
            first.fixes.join("; or ")
        ));
    }
}
