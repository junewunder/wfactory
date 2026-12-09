use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use store::Store;
use tracker::{Every, OWNER_ACTOR, Schedule, ScheduleRow, TakenRun};
use wait_timeout::ChildExt;

use crate::hand::Hand;
use crate::output::{Output, Render};

pub type CommandFn = fn(&clap::ArgMatches, &mut Hand<'_>) -> anyhow::Result<()>;
pub type EveryFn = fn(&mut Hand<'_>) -> Result<(), String>;

pub struct OwnCommand {
    pub command: clap::Command,
    pub run: CommandFn,
}

pub struct Scheduled {
    pub name: String,
    pub interval: SignedDuration,
    pub run: EveryFn,
}

impl Scheduled {
    fn every(&self) -> Every<'_> {
        Every {
            name: &self.name,
            interval: self.interval,
        }
    }
}

pub const SCHEDULE_STDERR_DIR: &str = "schedule";

pub fn check_own_names(
    builtin: &clap::Command,
    commands: &[OwnCommand],
    scheduled: &[Scheduled],
) -> Result<(), String> {
    let builtin_names: Vec<(String, String)> = builtin
        .get_subcommands()
        .flat_map(|sub| {
            names_of(sub)
                .into_iter()
                .map(move |name| (name, sub.get_name().to_owned()))
        })
        .chain([(String::from("help"), String::from("help"))])
        .collect();
    for (n, own) in commands.iter().enumerate() {
        for name in names_of(&own.command) {
            if let Some((_, taken_by)) = builtin_names.iter().find(|(found, _)| *found == name) {
                return Err(format!(
                    "the factory's command {:?} has the name {name:?}, which the built-in command {taken_by:?} answers to: rename the factory's command",
                    own.command.get_name()
                ));
            }
            if let Some(earlier) = commands[..n]
                .iter()
                .find(|earlier| names_of(&earlier.command).contains(&name))
            {
                return Err(format!(
                    "the factory's commands {:?} and {:?} both answer to {name:?}: rename one",
                    earlier.command.get_name(),
                    own.command.get_name()
                ));
            }
        }
    }
    for (n, every) in scheduled.iter().enumerate() {
        if !tracker::is_schedule_name(&every.name) {
            return Err(format!(
                "{:?} is not a scheduled function's name: {}",
                every.name,
                tracker::SCHEDULE_NAME_RULE
            ));
        }
        if every.interval <= SignedDuration::ZERO {
            return Err(format!(
                "the scheduled function {} needs a positive interval, not {:#}",
                every.name, every.interval
            ));
        }
        if scheduled[..n]
            .iter()
            .any(|earlier| earlier.name == every.name)
        {
            return Err(format!(
                "two scheduled functions are named {:?}: rename one",
                every.name
            ));
        }
    }
    Ok(())
}

fn names_of(command: &clap::Command) -> Vec<String> {
    std::iter::once(command.get_name())
        .chain(command.get_all_aliases())
        .map(str::to_owned)
        .collect()
}

pub fn find<'a>(scheduled: &'a [Scheduled], name: &str) -> anyhow::Result<&'a Scheduled> {
    scheduled
        .iter()
        .find(|every| every.name == name)
        .ok_or_else(|| {
            let known: Vec<&str> = scheduled.iter().map(|every| every.name.as_str()).collect();
            if known.is_empty() {
                anyhow::anyhow!("no scheduled function named {name}: this factory has none")
            } else {
                anyhow::anyhow!(
                    "no scheduled function named {name}: this factory has {}",
                    known.join(", ")
                )
            }
        })
}

pub fn run_in_hand(every: &Scheduled, hand: &mut Hand<'_>, taken: &TakenRun) -> Option<String> {
    let span = tracing::info_span!("schedule", function = every.name, run = taken.run);
    span.in_scope(|| (every.run)(hand).err())
}

#[derive(Debug, Serialize)]
pub struct RunLine {
    pub function: String,
    pub run: u32,
    pub outcome: &'static str,
    pub error: Option<String>,
}

impl RunLine {
    pub fn new(taken: &TakenRun, error: Option<String>) -> RunLine {
        RunLine {
            function: taken.name.clone(),
            run: taken.run,
            outcome: if error.is_some() { "failed" } else { "ran" },
            error,
        }
    }

    pub fn exit_code(&self) -> ExitCode {
        if self.error.is_some() {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        }
    }
}

impl Render for RunLine {
    fn human(&self) -> String {
        match &self.error {
            None => format!(
                "scheduled function {} ran (run {})",
                self.function, self.run
            ),
            Some(error) => format!(
                "scheduled function {} failed (run {}): {error}",
                self.function, self.run
            ),
        }
    }
}

pub fn take_by_hand(
    store: &mut Store,
    every: &Scheduled,
    taken: Option<u32>,
    now: Timestamp,
) -> anyhow::Result<TakenRun> {
    let Some(run) = taken else {
        return Ok(Schedule::new(store).take_now(every.every(), OWNER_ACTOR, now)?);
    };
    let row = Schedule::new(store).row(&every.name)?;
    match row {
        Some(row) if row.run == run && row.running() => Ok(TakenRun {
            name: every.name.clone(),
            run,
        }),
        _ => anyhow::bail!(
            "run {run} of the scheduled function {} is no longer in flight: it ended or was taken again",
            every.name
        ),
    }
}

#[derive(Debug, Serialize)]
pub struct ListLine {
    pub function: String,
    pub every: String,
    pub last: Option<ScheduleRow>,
}

impl Render for ListLine {
    fn human(&self) -> String {
        let Some(last) = &self.last else {
            return format!("{}  every {}  never run", self.function, self.every);
        };
        let state = if last.running() {
            format!("running in {} since {}", last.holder, last.started_at)
        } else {
            format!("last started {} by {}", last.started_at, last.holder)
        };
        let ended = match (&last.ended_at, &last.error) {
            (None, _) => String::new(),
            (Some(at), None) => format!(", last ended {at}, ok"),
            (Some(at), Some(error)) => format!(", last ended {at}, failed: {error}"),
        };
        format!("{}  every {}  {state}{ended}", self.function, self.every)
    }
}

#[derive(Debug, Serialize)]
pub struct Listed(pub Vec<ListLine>);

impl Render for Listed {
    fn human(&self) -> String {
        if self.0.is_empty() {
            return String::from("this factory has no scheduled functions\n");
        }
        self.0
            .iter()
            .map(|line| format!("{}\n", line.human()))
            .collect()
    }
}

pub fn list(store: &mut Store, scheduled: &[Scheduled]) -> anyhow::Result<Listed> {
    let rows = Schedule::new(store).list()?;
    Ok(Listed(
        scheduled
            .iter()
            .map(|every| ListLine {
                function: every.name.clone(),
                every: format!("{:#}", every.interval),
                last: rows.iter().find(|row| row.name == every.name).cloned(),
            })
            .collect(),
    ))
}

pub struct LaneRun<'a> {
    pub exe: &'a str,
    pub state_dir: &'a Path,
    pub root: &'a Path,
    pub holder: &'a str,
}

pub fn run_one_due(
    store: &mut Store,
    scheduled: &[Scheduled],
    lane: &LaneRun<'_>,
    clock: &dyn Fn() -> Timestamp,
    out: Output,
) -> anyhow::Result<bool> {
    let functions: Vec<Every<'_>> = scheduled.iter().map(Scheduled::every).collect();
    let taken_at = clock();
    let Some(taken) = Schedule::new(store).take_due(&functions, lane.holder, taken_at)? else {
        return Ok(false);
    };
    let every = find(scheduled, &taken.name)?;
    let left = every.interval - clock().duration_since(taken_at);
    let unrecorded = run_child(lane, &taken, every.interval, left);
    if let Some(why) = unrecorded {
        let still_running = Schedule::new(store)
            .row(&taken.name)?
            .is_some_and(|row| row.run == taken.run && row.running());
        if still_running {
            Schedule::new(store).end(&taken, Some(&why), clock())?;
        }
    }
    let error = Schedule::new(store)
        .row(&taken.name)?
        .filter(|row| row.ended_run == Some(taken.run))
        .and_then(|row| row.error);
    out.show(&RunLine::new(&taken, error))?;
    Ok(true)
}

fn run_child(
    lane: &LaneRun<'_>,
    taken: &TakenRun,
    interval: SignedDuration,
    left: SignedDuration,
) -> Option<String> {
    let dir = lane.state_dir.join(SCHEDULE_STDERR_DIR);
    let stderr_path = dir.join(format!("{}.stderr", taken.name));
    let stderr =
        match std::fs::create_dir_all(&dir).and_then(|()| std::fs::File::create(&stderr_path)) {
            Ok(file) => file,
            Err(error) => return Some(format!("cannot write {}: {error}", stderr_path.display())),
        };
    let child = Command::new(lane.exe)
        .arg("--state-dir")
        .arg(lane.state_dir)
        .args([
            "schedule",
            "run",
            &taken.name,
            "--taken",
            &taken.run.to_string(),
        ])
        .current_dir(lane.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => return Some(format!("cannot start {}: {error}", lane.exe)),
    };
    let waited = child.wait_timeout(left.max(SignedDuration::ZERO).unsigned_abs());
    let tail = || {
        let text = std::fs::read_to_string(&stderr_path).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(10)..].join("\n")
    };
    match waited {
        Ok(Some(status)) if status.success() => None,
        Ok(Some(status)) => Some(format!("its process ended with {status}: {}", tail())),
        Ok(None) => {
            let _ = child.kill();
            let _ = child.wait();
            Some(format!(
                "it ran past its interval of {interval:#} and was stopped: a scheduled function is for seconds of work, and files a task for anything longer"
            ))
        }
        Err(error) => Some(format!("cannot wait for its process: {error}")),
    }
}
