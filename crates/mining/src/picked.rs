use std::path::PathBuf;

use anyhow::Context;
use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{Arg, ArgMatches};
use facts::Sessions;
use jiff::Timestamp;
use wf::Hand;

use crate::calls::{Calls, StateLog};
use crate::opened::Picked;

const SESSIONS: &str = "sessions";

fn one_of(choices: &[Picked], by_default: Picked) -> Arg {
    Arg::new(SESSIONS)
        .long(SESSIONS)
        .value_name("WHICH")
        .value_parser(
            PossibleValuesParser::new(choices.iter().map(|picked| picked.as_str())).map(|word| {
                Picked::ALL
                    .into_iter()
                    .find(|picked| picked.as_str() == word)
                    .unwrap_or_default()
            }),
        )
        .default_value(by_default.as_str())
}

pub(crate) fn lanes_or_opened_arg() -> Arg {
    one_of(&[Picked::Lanes, Picked::Opened], Picked::Lanes)
        .help("Whose sessions to count: lanes for those of lanes and reviewers, from the log; opened for the sessions someone opened, whole, from the transcripts of this checkout and its worktrees")
}

pub(crate) fn sessions_arg() -> Arg {
    one_of(&Picked::ALL, Picked::default())
        .help("Whose sessions to count: lanes for what the log holds of lanes and reviewers, and of each session someone opened while it had a unit; opened for the sessions someone opened, whole, from the transcripts of this checkout and its worktrees; both for every session once")
}

pub(crate) fn picked(asked: &ArgMatches) -> Picked {
    asked
        .get_one::<Picked>(SESSIONS)
        .copied()
        .unwrap_or_default()
}

pub(crate) fn missing_transcripts(asked: &ArgMatches) -> Option<PathBuf> {
    lane::default_projects_dir()
        .filter(|projects| picked(asked) != Picked::Lanes && !projects.is_dir())
}

pub(crate) fn picked_calls(
    asked: &ArgMatches,
    log: &StateLog,
    since_micros: Option<i64>,
    owner_jobs: &[String],
    hand: &Hand<'_>,
) -> anyhow::Result<Calls> {
    calls_of(picked(asked), log, since_micros, owner_jobs, hand)
}

pub(crate) fn calls_of(
    picked: Picked,
    log: &StateLog,
    since_micros: Option<i64>,
    owner_jobs: &[String],
    hand: &Hand<'_>,
) -> anyhow::Result<Calls> {
    if picked == Picked::Lanes {
        return log.calls(since_micros, owner_jobs);
    }
    let since = since_micros.map(Timestamp::from_microsecond).transpose()?;
    let found = Sessions::find(hand, &[])
        .and_then(|sessions| sessions.opened(since))
        .with_context(|| {
            format!(
                "cannot find the sessions someone opened: --{SESSIONS} lanes reads the log alone"
            )
        })?;
    log.calls_picked(picked, &found, since_micros, owner_jobs)
}
