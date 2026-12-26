use jiff::SignedDuration;

use super::parsers::parse_duration;
use crate::unit_name::{UnitName, VALUE_NAME};

#[derive(Debug, clap::Args)]
pub struct LogAsked {
    #[arg(
        long,
        help = "Only events with this name, such as transition or cmd.end"
    )]
    pub name: Option<String>,
    #[arg(
        long,
        value_name = VALUE_NAME,
        help = "Only events about this unit, named by its id, its key, OWNER/REPO#N or issue:N: its transitions, and events carrying it or logged inside a span that carries it"
    )]
    pub unit: Option<UnitName>,
    #[arg(long, help = "Only events about this job id")]
    pub job: Option<i64>,
    #[arg(long, value_parser = parse_duration, help = "Only events this recent, such as 90s, 30m or 2h")]
    pub since: Option<SignedDuration>,
    #[arg(
        long,
        help = "Only events at this level or more severe: trace, debug, info, warn or error"
    )]
    pub level: Option<tracing::Level>,
    #[arg(
        long,
        default_value_t = 50,
        help = "Show at most this many of the newest matching events"
    )]
    pub limit: u32,
    #[arg(long, conflicts_with_all = ["name", "unit", "job", "level"], help = "Run this one query instead, read-only, and print its rows")]
    pub sql: Option<String>,
    #[arg(
        long,
        value_name = "NAME",
        num_args = 0..=1,
        conflicts_with_all = ["name", "unit", "job", "since", "level", "limit", "sql"],
        help = "Print instead what a row of each table and view of the log and the state is, with its columns and the unit of each time, or only those called NAME, such as state.unit"
    )]
    pub tables: Option<Option<String>>,
}
