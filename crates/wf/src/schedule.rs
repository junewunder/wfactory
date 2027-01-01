use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use store::Store;
use tracker::{Every, OWNER_ACTOR, Schedule, ScheduleRow, TakenRun};
use wait_timeout::ChildExt;

use crate::hand::Hand;
use crate::on_machine::MACHINE;
use crate::output::{Output, Render};

pub type CommandFn = fn(&clap::ArgMatches, &mut Hand<'_>) -> anyhow::Result<()>;
pub type ExitCodeFn = fn(&clap::ArgMatches, &mut Hand<'_>) -> anyhow::Result<ExitCode>;
pub type EveryFn = fn(&mut Hand<'_>) -> Result<(), String>;

type CallWithData =
    dyn Fn(&clap::ArgMatches, &Hand<'_, ()>) -> anyhow::Result<ExitCode> + Send + Sync + 'static;

pub enum Handler {
    WithStore(ExitCodeFn),
    WithoutStore(fn(&clap::ArgMatches, &Hand<'_, ()>) -> anyhow::Result<ExitCode>),
    WithData(Box<CallWithData>),
}

impl Handler {
    pub fn with_data(
        run: impl Fn(&clap::ArgMatches, &Hand<'_, ()>) -> anyhow::Result<ExitCode>
        + Send
        + Sync
        + 'static,
    ) -> Handler {
        Handler::WithData(Box::new(run))
    }
}

pub struct OwnCommand {
    pub command: clap::Command,
    pub run: OwnRun,
}

pub enum OwnRun {
    Succeeds(CommandFn),
    Exits {
        run: ExitCodeFn,
        on_error: u8,
    },
    Subcommands {
        with_none: Option<Handler>,
        runs: BTreeMap<String, Handler>,
        on_error: u8,
    },
}

impl OwnRun {
    pub fn on_error(&self) -> ExitCode {
        match self {
            OwnRun::Succeeds(_) => ExitCode::FAILURE,
            OwnRun::Exits { on_error, .. } | OwnRun::Subcommands { on_error, .. } => {
                ExitCode::from(*on_error)
            }
        }
    }

    pub fn call(&self, matches: &clap::ArgMatches, hand: Hand<'_, ()>) -> anyhow::Result<ExitCode> {
        let (run, matches) = match self {
            OwnRun::Succeeds(run) => {
                return hand
                    .with_store(|hand| run(matches, hand))
                    .map(|()| ExitCode::SUCCESS);
            }
            OwnRun::Exits { run, .. } => (run, matches),
            OwnRun::Subcommands {
                with_none, runs, ..
            } => {
                let (handler, asked) = match (matches.subcommand(), with_none) {
                    (Some((name, sub)), _) => match runs.get(name) {
                        Some(handler) => (handler, sub),
                        None => anyhow::bail!("unknown subcommand {name}: see --help"),
                    },
                    (None, Some(handler)) => (handler, matches),
                    (None, None) => anyhow::bail!("name a subcommand: see --help"),
                };
                match handler {
                    Handler::WithoutStore(run) => return run(asked, &hand),
                    Handler::WithData(run) => return run(asked, &hand),
                    Handler::WithStore(run) => (run, asked),
                }
            }
        };
        hand.with_store(|hand| run(matches, hand))
    }
}

#[derive(Clone)]
pub enum Runs {
    Own(EveryFn),
    Probes(Vec<tracker::Probe>),
    Backup { into: std::path::PathBuf, keep: u32 },
}

pub struct Scheduled {
    pub name: String,
    pub interval: SignedDuration,
    pub run: Runs,
}

pub const PROBES_FUNCTION: &str = "probes";

pub fn probes_function(probes: &[tracker::Probe]) -> Option<Scheduled> {
    let interval = probes.iter().map(|probe| probe.every).min()?;
    Some(Scheduled {
        name: String::from(PROBES_FUNCTION),
        interval,
        run: Runs::Probes(probes.to_vec()),
    })
}

pub fn check_probes(probes: &[tracker::Probe], scheduled: &[Scheduled]) -> Result<(), String> {
    for (n, probe) in probes.iter().enumerate() {
        if !tracker::is_probe_name(&probe.name) {
            return Err(format!(
                "{:?} is not a probe's name: {}",
                probe.name,
                tracker::PROBE_NAME_RULE
            ));
        }
        if probe.every <= SignedDuration::ZERO {
            return Err(format!(
                "the probe {} needs a positive interval, not {:#}",
                probe.name, probe.every
            ));
        }
        if probes[..n].iter().any(|earlier| earlier.name == probe.name) {
            return Err(format!("two probes are named {:?}: rename one", probe.name));
        }
    }
    if !probes.is_empty() && scheduled.iter().any(|every| every.name == PROBES_FUNCTION) {
        return Err(format!(
            "the scheduled function name {PROBES_FUNCTION} is the built-in one that runs the factory's probes: rename the factory's own"
        ));
    }
    Ok(())
}

pub fn run_probes(hand: &mut Hand<'_>, probes: &[tracker::Probe]) -> Result<(), String> {
    let ran = tracker::Probes::new(hand.store)
        .run_due(probes, hand.clock)
        .map_err(|error| error.to_string())?;
    for one in ran {
        hand.say(&format!(
            "{}{}:{}: {}",
            tracker::PROBE_PREFIX,
            one.name,
            one.arg,
            one.probed
        ))
        .map_err(|error| error.to_string())?;
    }
    Ok(())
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
const BY: &str = "by";

pub fn check_own_names(
    builtin: &clap::Command,
    commands: &[OwnCommand],
    scheduled: &[Scheduled],
) -> Result<(), String> {
    let builtin_names: BTreeMap<&str, &str> = builtin
        .get_subcommands()
        .flat_map(|sub| names_of(sub).map(move |name| (name, sub.get_name())))
        .chain([("help", "help")])
        .collect();
    let mut own_names: BTreeMap<&str, &str> = BTreeMap::new();
    for own in commands {
        if let Some(path) = with_its_own_machine(&own.command) {
            return Err(format!(
                "the factory's command {path:?} has a flag --{MACHINE}, which every command takes to name the machine it runs on: rename the flag"
            ));
        }
        for name in names_of(&own.command) {
            if let Some(taken_by) = builtin_names.get(name) {
                return Err(format!(
                    "the factory's command {:?} has the name {name:?}, which the built-in command {taken_by:?} answers to: if that command already does this, build on it, and `harness-anything --help` lists the calls that do, or else rename the factory's command",
                    own.command.get_name()
                ));
            }
            if let Some(earlier) = own_names.get(name) {
                return Err(format!(
                    "the factory's commands {earlier:?} and {:?} both answer to {name:?}: rename one",
                    own.command.get_name()
                ));
            }
        }
        own_names.extend(names_of(&own.command).map(|name| (name, own.command.get_name())));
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

pub fn check_own_help(commands: &[OwnCommand]) -> Result<(), String> {
    commands
        .iter()
        .find_map(|own| without_about(&own.command, ""))
        .map_or(Ok(()), |path| {
            Err(format!(
                "the factory's command {path:?} has no about: say in .about(...) when to use the command, which is all a session has to find it by in --help"
            ))
        })
}

fn without_about(command: &clap::Command, above: &str) -> Option<String> {
    let path = format!("{above}{}", command.get_name());
    if command.get_about().is_none_or(shows_nothing) {
        return Some(path);
    }
    let above = format!("{path} ");
    command
        .get_subcommands()
        .find_map(|sub| without_about(sub, &above))
}

fn shows_nothing(about: &clap::builder::StyledStr) -> bool {
    let styled = about.ansi().to_string();
    let starts_with_a_shown_letter = styled
        .trim_start()
        .starts_with(|first: char| !first.is_control());
    !starts_with_a_shown_letter && about.to_string().trim().is_empty()
}

pub fn declares_its_own_by(command: &clap::Command, asked: &clap::ArgMatches) -> bool {
    command.get_arguments().any(|arg| arg.get_id() == BY)
        || asked.subcommand().is_some_and(|(name, asked)| {
            command
                .find_subcommand(name)
                .is_some_and(|sub| declares_its_own_by(sub, asked))
        })
}

fn with_its_own_machine(command: &clap::Command) -> Option<String> {
    let own = command.get_arguments().any(|arg| {
        arg.get_long() == Some(MACHINE)
            || arg
                .get_all_aliases()
                .is_some_and(|aliases| aliases.contains(&MACHINE))
    });
    let name = command.get_name();
    if own {
        return Some(name.to_owned());
    }
    command
        .get_subcommands()
        .find_map(with_its_own_machine)
        .map(|below| format!("{name} {below}"))
}

fn names_of(command: &clap::Command) -> impl Iterator<Item = &str> {
    std::iter::once(command.get_name()).chain(command.get_all_aliases())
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

pub struct ByHand {
    pub taken: TakenRun,
    pub stop_at: Timestamp,
}

pub fn take_by_hand(
    store: &mut Store,
    every: &Scheduled,
    taken: Option<u32>,
    now: Timestamp,
) -> anyhow::Result<ByHand> {
    let (taken, started_at) = match taken {
        None => (
            Schedule::new(store).take_now(every.every(), OWNER_ACTOR, now)?,
            now,
        ),
        Some(run) => match Schedule::new(store).row(&every.name)? {
            Some(row) if row.run == run && row.running() => (
                TakenRun {
                    name: every.name.clone(),
                    run,
                },
                row.started_at,
            ),
            _ => anyhow::bail!(
                "run {run} of the scheduled function {} is no longer in flight: it ended or was taken again",
                every.name
            ),
        },
    };
    let margin = (every.interval / 4).min(SignedDuration::try_from(WATCH_EVERY * 2)?);
    let stop_at = started_at
        .checked_add(every.interval - margin)
        .unwrap_or(started_at);
    Ok(ByHand { taken, stop_at })
}

pub const WATCH_EVERY: std::time::Duration = std::time::Duration::from_millis(200);
pub const ABANDONED_EXIT: u8 = 3;
pub const LANE_GONE: &str = "the lane that took it is gone";

pub fn past_its_interval(interval: SignedDuration) -> String {
    format!(
        "it ran past its interval of {interval:#} and was stopped: a scheduled function is for seconds of work, and files a unit for anything longer"
    )
}

pub fn why_abandoned(
    every: &Scheduled,
    lane: Option<u32>,
    stop_at: Timestamp,
    now: Timestamp,
) -> Option<String> {
    if lane.is_some_and(|lane| std::os::unix::process::parent_id() != lane) {
        Some(String::from(LANE_GONE))
    } else if now >= stop_at {
        Some(past_its_interval(every.interval))
    } else {
        None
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

pub fn run_every_due(
    store: &mut Store,
    scheduled: &[Scheduled],
    lane: &LaneRun<'_>,
    clock: &dyn Fn() -> Timestamp,
    out: Output,
) -> anyhow::Result<bool> {
    let mut ran = std::collections::BTreeSet::new();
    while let Some(name) = run_one_due(store, scheduled, lane, clock, out)? {
        if !ran.insert(name) {
            break;
        }
    }
    Ok(!ran.is_empty())
}

pub fn run_one_due(
    store: &mut Store,
    scheduled: &[Scheduled],
    lane: &LaneRun<'_>,
    clock: &dyn Fn() -> Timestamp,
    out: Output,
) -> anyhow::Result<Option<String>> {
    let functions: Vec<Every<'_>> = scheduled.iter().map(Scheduled::every).collect();
    let taken_at = clock();
    let Some(taken) = Schedule::new(store).take_due(&functions, lane.holder, taken_at)? else {
        return Ok(None);
    };
    let every = find(scheduled, &taken.name)?;
    let left = every.interval - clock().duration_since(taken_at);
    let span = tracing::info_span!(
        "schedule",
        function = taken.name,
        run = taken.run,
        lane = lane.holder
    );
    let unrecorded = span.in_scope(|| run_child(lane, &taken, every.interval, left));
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
    Ok(Some(taken.name))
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
    let state_dir = match std::path::absolute(lane.state_dir) {
        Ok(dir) => dir,
        Err(error) => {
            return Some(format!(
                "cannot resolve {}: {error}",
                lane.state_dir.display()
            ));
        }
    };
    let child = Command::new(lane.exe)
        .arg("--state-dir")
        .arg(&state_dir)
        .args([
            "schedule",
            "run",
            &taken.name,
            "--taken",
            &taken.run.to_string(),
            "--lane",
            &std::process::id().to_string(),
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
        Ok(Some(status)) if status.code() != Some(i32::from(ABANDONED_EXIT)) => {
            Some(format!("its process ended with {status}: {}", tail()))
        }
        Ok(found) => {
            if found.is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
            Some(past_its_interval(interval))
        }
        Err(error) => Some(format!("cannot wait for its process: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use clap::Command;
    use jiff::SignedDuration;

    use super::{OwnCommand, Scheduled, check_own_help, check_own_names, check_probes};

    fn nothing(_: &clap::ArgMatches, _: &mut crate::Hand<'_>) -> anyhow::Result<()> {
        Ok(())
    }

    fn fine(_: &mut crate::Hand<'_>) -> Result<(), String> {
        Ok(())
    }

    fn own(command: Command) -> OwnCommand {
        OwnCommand {
            command,
            run: super::OwnRun::Succeeds(nothing),
        }
    }

    fn every(name: &str, interval: SignedDuration) -> Scheduled {
        Scheduled {
            name: name.to_owned(),
            interval,
            run: super::Runs::Own(fine),
        }
    }

    fn builtin() -> Command {
        Command::new("f")
            .subcommand(Command::new("lane"))
            .subcommand(Command::new("tracker").alias("t"))
    }

    #[test]
    fn a_command_named_like_a_built_in_or_its_alias_is_refused_naming_both() {
        let refused = check_own_names(&builtin(), &[own(Command::new("lane"))], &[]).unwrap_err();
        assert!(refused.contains("\"lane\""), "{refused}");
        let refused =
            check_own_names(&builtin(), &[own(Command::new("tally").alias("t"))], &[]).unwrap_err();
        assert!(
            refused.contains("\"tally\"") && refused.contains("\"tracker\""),
            "{refused}"
        );
        let refused = check_own_names(&builtin(), &[own(Command::new("help"))], &[]).unwrap_err();
        assert!(refused.contains("\"help\""), "{refused}");
    }

    #[test]
    fn a_command_with_a_flag_machine_of_its_own_at_any_depth_is_refused() {
        let machine = clap::Arg::new("which").long("machine");
        let tally = Command::new("tally").subcommand(Command::new("day").arg(machine));
        let refused = check_own_names(&builtin(), &[own(tally)], &[]).unwrap_err();
        assert!(
            refused.contains("\"tally day\"") && refused.contains("rename the flag"),
            "{refused}"
        );
    }

    #[test]
    fn a_command_with_a_machine_of_its_own_that_is_no_flag_is_taken() {
        let tally = Command::new("tally").arg(clap::Arg::new("machine"));
        assert_eq!(check_own_names(&builtin(), &[own(tally)], &[]), Ok(()));
    }

    #[test]
    fn two_of_the_factorys_commands_answering_to_one_name_are_refused_naming_both() {
        let refused = check_own_names(
            &builtin(),
            &[
                own(Command::new("count")),
                own(Command::new("tally").alias("count")),
            ],
            &[],
        )
        .unwrap_err();
        assert!(
            refused.contains("\"count\"") && refused.contains("\"tally\""),
            "{refused}"
        );
    }

    #[test]
    fn a_command_with_no_about_at_any_depth_is_refused_by_its_whole_path() {
        let tally = |leaf: Command| {
            let by_kind = Command::new("by-kind").about("Use it to count one kind");
            [own(Command::new("tally")
                .about("Use it to count units")
                .subcommand(by_kind.subcommand(leaf)))]
        };
        let leaf = Command::new("open");
        assert!(check_own_help(&tally(leaf.clone().about("Use it before a run"))).is_ok());
        assert!(check_own_help(&tally(leaf.clone().about("\u{1b}[1mUse\u{1b}[0m it"))).is_ok());
        for undescribed in [
            leaf.clone(),
            leaf.clone().about(" \n"),
            leaf.about(" \u{1b}[1m \u{1b}[0m\n"),
        ] {
            let refused = check_own_help(&tally(undescribed)).unwrap_err();
            assert!(
                refused.contains("\"tally by-kind open\"") && refused.contains("when to use"),
                "{refused}"
            );
        }
        let refused = check_own_help(&[own(Command::new("tally"))]).unwrap_err();
        assert!(refused.contains("\"tally\""), "{refused}");
    }

    #[test]
    fn a_scheduled_function_needs_a_plain_unique_name_and_a_positive_interval() {
        let minute = SignedDuration::from_mins(1);
        assert!(check_own_names(&builtin(), &[], &[every("file-unwritten", minute)]).is_ok());
        let refused = check_own_names(&builtin(), &[], &[every("File", minute)]).unwrap_err();
        assert!(refused.contains("lowercase"), "{refused}");
        let refused = check_own_names(&builtin(), &[], &[every("a", minute), every("a", minute)])
            .unwrap_err();
        assert!(refused.contains("two scheduled functions"), "{refused}");
        let refused =
            check_own_names(&builtin(), &[], &[every("a", SignedDuration::ZERO)]).unwrap_err();
        assert!(refused.contains("positive interval"), "{refused}");
    }

    fn never(_: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn probe(name: &str, every: SignedDuration) -> tracker::Probe {
        tracker::Probe::new(name, every, never)
    }

    #[test]
    fn a_probe_needs_a_plain_unique_name_and_a_positive_interval_and_the_name_probes_is_kept_for_them()
     {
        let minute = SignedDuration::from_mins(1);
        assert!(check_probes(&[probe("crate-published", minute)], &[]).is_ok());
        let refused = check_probes(&[probe("Crate", minute)], &[]).unwrap_err();
        assert!(refused.contains("is not a probe's name"), "{refused}");
        let refused = check_probes(&[probe("up", SignedDuration::ZERO)], &[]).unwrap_err();
        assert!(refused.contains("positive interval"), "{refused}");
        let refused = check_probes(&[probe("up", minute), probe("up", minute)], &[]).unwrap_err();
        assert!(refused.contains("two probes are named"), "{refused}");
        let refused = check_probes(&[probe("up", minute)], &[every("probes", minute)]).unwrap_err();
        assert!(refused.contains("built-in"), "{refused}");
        assert!(
            check_probes(&[], &[every("probes", minute)]).is_ok(),
            "a factory with no probes may name its own function probes"
        );
    }

    #[test]
    fn a_function_due_again_as_soon_as_it_ends_does_not_keep_the_lane_from_its_unit() {
        let state = tempfile::tempdir().unwrap();
        let mut store = crate::commands::open_store(state.path(), crate::now()).unwrap();
        let asked = std::cell::Cell::new(0);
        let an_hour_on_each_look = || {
            asked.set(asked.get() + 1);
            assert!(asked.get() < 50, "the lane never stops running functions");
            jiff::Timestamp::UNIX_EPOCH + SignedDuration::from_hours(asked.get())
        };
        let minute = SignedDuration::from_mins(1);
        let lane = super::LaneRun {
            exe: "true",
            state_dir: state.path(),
            root: state.path(),
            holder: "a",
        };
        let ran = super::run_every_due(
            &mut store,
            &[every("first", minute), every("second", minute)],
            &lane,
            &an_hour_on_each_look,
            crate::output::Output::of(true),
        )
        .unwrap();
        assert!(ran);
        let runs: Vec<(String, u32)> = tracker::Schedule::new(&mut store)
            .list()
            .unwrap()
            .into_iter()
            .map(|row| (row.name, row.run))
            .collect();
        assert_eq!(
            runs,
            [(String::from("first"), 2), (String::from("second"), 1)]
        );
    }
}
