use std::path::PathBuf;
use std::str::FromStr;

use clap::{Args, Parser, Subcommand};
use jiff::SignedDuration;
use machines::task::State;
use strum::IntoEnumIterator;

use crate::logging::Verbosity;

#[derive(Debug, Parser)]
#[command(
    name = "wf",
    about = "wfactory 2: a queue of tasks that agents claim, work and hand back"
)]
pub struct Cli {
    #[command(flatten)]
    pub global: Global,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Args)]
pub struct Global {
    #[arg(
        long,
        global = true,
        env = "WF_STATE_DIR",
        help = "Directory holding the state and the log; defaults to .wf at the top of the git checkout, else ./.wf"
    )]
    pub state_dir: Option<PathBuf>,
    #[arg(long, global = true, help = "Print one JSON value instead of text")]
    pub json: bool,
    #[arg(
        short,
        long,
        global = true,
        action = clap::ArgAction::Count,
        conflicts_with = "quiet",
        help = "Log more to stderr: -v for debug, -vv for trace"
    )]
    pub verbose: u8,
    #[arg(
        short,
        long,
        global = true,
        help = "Log only warnings and errors to stderr"
    )]
    pub quiet: bool,
}

impl Global {
    pub fn verbosity(&self) -> Verbosity {
        Verbosity {
            verbose: self.verbose,
            quiet: self.quiet,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    #[command(about = "Queue a new task at the back of the line")]
    Add {
        #[arg(help = "A short title for the task")]
        title: String,
        #[arg(long, default_value = "", help = "What the task asks for, in full")]
        body: String,
    },
    #[command(about = "List tasks in queue order")]
    List {
        #[arg(long, value_parser = parse_state, help = "Only tasks in this state, such as queued or stuck")]
        state: Option<State>,
    },
    #[command(about = "Show one task and every transition it went through")]
    Show {
        #[arg(help = "The task's id")]
        id: i64,
    },
    #[command(
        about = "Claim the oldest queued task, after returning any claim whose lease ran out"
    )]
    Claim {
        #[arg(
            long,
            help = "Who is claiming: the name later commands log as the actor"
        )]
        holder: String,
        #[arg(long, default_value = "30m", value_parser = parse_duration, help = "How long the claim holds without a renew, such as 90s, 30m or 2h")]
        ttl: SignedDuration,
    },
    #[command(about = "Extend the lease of a task you hold")]
    Renew {
        #[arg(help = "The task's id")]
        id: i64,
        #[arg(long, help = "The attempt number your claim returned")]
        attempt: u32,
        #[arg(long, default_value = "30m", value_parser = parse_duration, help = "The new lease, counted from now, such as 90s, 30m or 2h")]
        ttl: SignedDuration,
    },
    #[command(about = "Mark a task you hold as done")]
    Finish {
        #[arg(help = "The task's id")]
        id: i64,
        #[arg(long, help = "The attempt number your claim returned")]
        attempt: u32,
        #[arg(long, default_value = "", help = "What was done")]
        note: String,
    },
    #[command(
        about = "Hand a task you hold back to the queue; on its last attempt it goes to stuck instead"
    )]
    Release {
        #[arg(help = "The task's id")]
        id: i64,
        #[arg(long, help = "The attempt number your claim returned")]
        attempt: u32,
        #[arg(long, help = "Why the task goes back")]
        reason: String,
    },
    #[command(about = "Hand a task you hold to the owner as stuck")]
    Escalate {
        #[arg(help = "The task's id")]
        id: i64,
        #[arg(long, help = "The attempt number your claim returned")]
        attempt: u32,
        #[arg(long, help = "What the owner needs to decide")]
        reason: String,
    },
    #[command(about = "Owner: put a stuck task back in the queue")]
    Requeue {
        #[arg(help = "The task's id")]
        id: i64,
        #[arg(long, default_value = "", help = "Why it goes back")]
        note: String,
    },
    #[command(about = "Owner: set a queued or stuck task aside until it is unparked")]
    Park {
        #[arg(help = "The task's id")]
        id: i64,
        #[arg(long, default_value = "", help = "Why it waits")]
        note: String,
    },
    #[command(about = "Owner: put a parked task back in the queue")]
    Unpark {
        #[arg(help = "The task's id")]
        id: i64,
        #[arg(long, default_value = "", help = "Why it goes back")]
        note: String,
    },
    #[command(about = "Owner: drop a queued, stuck or parked task for good")]
    Drop {
        #[arg(help = "The task's id")]
        id: i64,
        #[arg(long, default_value = "", help = "Why it is dropped")]
        note: String,
    },
    #[command(
        about = "Show logged events, oldest first, or run one read-only SQL query on the log",
        after_help = "The log is log.db in the state directory, with tables span and event and views transition and command; --sql also sees the state as state.task, state.transition and state.meta."
    )]
    Log {
        #[arg(
            long,
            help = "Only events with this name, such as transition or cmd.end"
        )]
        name: Option<String>,
        #[arg(long, help = "Only events about this task id")]
        task: Option<i64>,
        #[arg(long, value_parser = parse_duration, help = "Only events this recent, such as 90s, 30m or 2h")]
        since: Option<SignedDuration>,
        #[arg(
            long,
            help = "Only events at this level or more severe: trace, debug, info, warn or error"
        )]
        level: Option<tracing::Level>,
        #[arg(
            long,
            default_value_t = 50,
            help = "Show at most this many of the newest matching events"
        )]
        limit: u32,
        #[arg(long, conflicts_with_all = ["name", "task", "since", "level"], help = "Run this one query instead, read-only, and print its rows")]
        sql: Option<String>,
    },
    #[command(about = "Print every state machine as a mermaid stateDiagram-v2")]
    Machines,
    #[command(about = "Print the state directory this invocation resolves to")]
    StateDir,
}

impl Command {
    pub fn name(&self) -> &'static str {
        match self {
            Command::Add { .. } => "add",
            Command::List { .. } => "list",
            Command::Show { .. } => "show",
            Command::Claim { .. } => "claim",
            Command::Renew { .. } => "renew",
            Command::Finish { .. } => "finish",
            Command::Release { .. } => "release",
            Command::Escalate { .. } => "escalate",
            Command::Requeue { .. } => "requeue",
            Command::Park { .. } => "park",
            Command::Unpark { .. } => "unpark",
            Command::Drop { .. } => "drop",
            Command::Log { .. } => "log",
            Command::Machines => "machines",
            Command::StateDir => "state-dir",
        }
    }
}

fn parse_state(text: &str) -> Result<State, String> {
    State::from_str(text).map_err(|_| {
        let states: Vec<String> = State::iter().map(|state| state.to_string()).collect();
        format!(
            "{text:?} is not a task state: use one of {}",
            states.join(", ")
        )
    })
}

pub fn parse_duration(text: &str) -> Result<SignedDuration, String> {
    let ttl = SignedDuration::from_str(text)
        .map_err(|error| format!("{text:?} is not a duration such as 90s, 30m or 2h: {error}"))?;
    if ttl <= SignedDuration::ZERO {
        return Err(format!("{text:?} is not a positive duration"));
    }
    Ok(ttl)
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::parse_duration;

    #[test]
    fn a_duration_takes_seconds_minutes_and_hours() {
        assert_eq!(parse_duration("90s"), Ok(SignedDuration::from_secs(90)));
        assert_eq!(parse_duration("30m"), Ok(SignedDuration::from_mins(30)));
        assert_eq!(parse_duration("2h"), Ok(SignedDuration::from_hours(2)));
        assert!(parse_duration("0s").is_err());
        assert!(parse_duration("soon").is_err());
    }

    #[test]
    fn a_bad_state_lists_every_state_including_parked() {
        let refused = super::parse_state("later").unwrap_err();
        assert!(refused.contains("parked"), "{refused}");
        assert_eq!(super::parse_state("parked"), Ok(super::State::Parked));
    }
}
