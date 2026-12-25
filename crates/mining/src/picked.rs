use anyhow::Context;
use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{Arg, ArgMatches};
use facts::Sessions;
use jiff::Timestamp;
use wf::Hand;

use crate::calls::{Calls, StateLog};
use crate::opened::Picked;

const SESSIONS: &str = "sessions";

pub(crate) fn sessions_arg() -> Arg {
    Arg::new(SESSIONS)
        .long(SESSIONS)
        .value_name("WHICH")
        .value_parser(
            PossibleValuesParser::new(Picked::ALL.map(Picked::as_str)).map(|word| {
                Picked::ALL
                    .into_iter()
                    .find(|picked| picked.as_str() == word)
                    .unwrap_or_default()
            }),
        )
        .default_value(Picked::default().as_str())
        .help("Whose sessions to count: lanes for what the log holds of lanes and reviewers, and of each session someone opened while it had a unit; opened for the sessions someone opened, whole, from the transcripts of this checkout and its worktrees; both for every session once")
}

pub(crate) fn picked_calls(
    asked: &ArgMatches,
    log: &StateLog,
    since_micros: Option<i64>,
    owner_jobs: &[String],
    hand: &Hand<'_>,
) -> anyhow::Result<Calls> {
    let picked = asked
        .get_one::<Picked>(SESSIONS)
        .copied()
        .unwrap_or_default();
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
