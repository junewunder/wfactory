use clap::Args;
use jiff::SignedDuration;

use super::parsers::{parse_duration, parse_label, parse_most};

#[derive(Debug, Args)]
pub struct LaneArgs {
    #[arg(
        long,
        help = "The lane's name: the holder of its claims; only one lane by a name runs at a time"
    )]
    pub name: String,
    #[arg(
        long,
        conflicts_with = "until_empty",
        help = "Work one unit, then stop"
    )]
    pub once: bool,
    #[arg(long, help = "Work until nothing is queued, then stop")]
    pub until_empty: bool,
    #[arg(long, value_parser = parse_duration, help = "How long to wait before looking again when nothing is queued, such as 5s or 1m [default: 5s, unless the factory sets another]. Lanes check GitHub for changes to the shared listing on each look and read it in full after 10 minutes. Set WF_FRESH_ISSUES to ask afresh each time. A take by key always asks afresh")]
    pub idle: Option<SignedDuration>,
    #[arg(
        long,
        value_name = "LABEL",
        value_parser = parse_label,
        help = "Claim and resume only units carrying this label; repeat to take units carrying any of them"
    )]
    pub only: Vec<String>,
    #[arg(
        long,
        value_name = "LABEL",
        value_parser = parse_label,
        help = "Never claim or resume a unit carrying this label; repeat for more"
    )]
    pub not: Vec<String>,
    #[arg(
        long,
        help = "Which of the factory's kinds of lane this is, which says what it takes next; the factory's first unless set, and a run's own kind for each lane comes first"
    )]
    pub kind: Option<String>,
    #[arg(long, hide = true)]
    pub run: Option<i64>,
}

impl LaneArgs {
    pub fn labels(&self) -> tracker::LabelFilter {
        tracker::LabelFilter {
            only: self.only.clone(),
            not: self.not.clone(),
        }
    }
}

#[derive(Debug, Args)]
pub struct LanderArgs {
    #[arg(
        long,
        conflicts_with = "until_empty",
        help = "Land one candidate, then stop"
    )]
    pub once: bool,
    #[arg(
        long,
        help = "Work until no unit is queued, being worked or waiting to land, then stop"
    )]
    pub until_empty: bool,
    #[arg(long, value_parser = parse_duration, help = "How long to wait before looking again when nothing waits to land, such as 5s or 1m [default: 5s, unless the factory sets another]")]
    pub idle: Option<SignedDuration>,
    #[arg(
        long,
        help = "The scope this lander lands, in a factory with scopes, which needs one lander per scope; a factory without scopes refuses it"
    )]
    pub scope: Option<String>,
    #[arg(long, hide = true)]
    pub run: Option<i64>,
}

#[derive(Debug, Args)]
pub struct StackLanderArgs {
    #[arg(
        long,
        help = "Make one round over the pull requests finished now, then stop"
    )]
    pub once: bool,
    #[arg(long, default_value = "1m", value_parser = parse_duration, help = "How long to wait before looking again after a round that landed nothing, such as 30s or 5m")]
    pub idle: SignedDuration,
    #[arg(long, default_value_t = lane::DEFAULT_MOST_STACKED, value_parser = parse_most, help = "How many pull requests one stack holds at most; a bad one among N costs about 2 log2 N more gate runs")]
    pub most: usize,
    #[arg(long, hide = true)]
    pub run: Option<i64>,
}
