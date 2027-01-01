use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::mpsc::{Receiver, RecvTimeoutError};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, Jobs, Policy, Request, TakesSlots, UnderAnotherRunner, WaitForRoom};
use machines::Machine;
use os::{JobName, Ps};
use serde::Serialize;
use store::Transition;
use tracker::UnitId;

use crate::cli::JobCommand;
use crate::commands::{open_store, table};
use crate::job_run::{self, Asked, NotRun, first_run_need};
use crate::job_variables::passed_from_the_shell;
use crate::jobs_heard::{heard_by_this_command, holder_running_this_command};
use crate::output::{Output, Render};
use crate::room::{
    DevServerInTheRoom, NamesFactoriesWithin, RoomShown, Uncounted, named_elsewhere, queue_in_log,
    since_in_words,
};

mod earlier;
mod hold;
mod listed;
mod running_for;
mod then_take;

use earlier::Earlier;
pub use earlier::{COMMANDS_SHOWN, RUNS_SHOWN};
pub use hold::{DEFAULT_HOLD, HOLD_FOR_PROCESS, hold_while_it_runs};
pub use listed::LATEST_ENDED;
use listed::{EndedShown, JobsListed};
pub use running_for::StepJob;
use running_for::{RunningFor, worth_telling};
use then_take::UnitAfterTheWait;

pub const JOBS_DIR: &str = "jobs";
pub const OWNER_ACTOR: &str = "owner";
pub const PASSED_THROUGH: &[&str] = &[
    "CODEX_HOME",
    "PATH",
    "HOME",
    lane::USAGE_FILE_ENV,
    lane::GITHUB_FILE_ENV,
    lane::FRESH_ISSUES_ENV,
    lane::GIT_PROTOCOLS_ENV,
    os::ADMISSION_DIR_ENV,
    os::OTHER_FACTORIES_ENV,
];

const WAIT_SUCCEEDED: u8 = 0;
const WAIT_ENDED_OTHERWISE: u8 = 1;
const WAIT_TIMED_OUT: u8 = 2;

pub fn execute(
    command: &JobCommand,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    (memory_reserve, slot_limits): (u64, BTreeMap<String, u32>),
    names_within: Option<NamesFactoriesWithin>,
    then_take: Option<UnitId>,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let ended = executed(
        command,
        state_dir,
        clock,
        (memory_reserve, slot_limits),
        names_within,
        then_take,
        out,
    );
    match command {
        JobCommand::Run { .. } => ended.context(NotRun),
        _ => ended,
    }
}

pub fn runner_in_use() -> &'static str {
    match jobs::job_runner() {
        Ok(runner) if runner.runner_name() == os::SERVICE_MANAGER => "systemd",
        Ok(runner) => runner.runner_name(),
        Err(_) => "the job runner of this machine, which its machine file does not tell",
    }
}

pub fn quiet_command(factory: &str, state_dir: &Path) -> [String; 4] {
    let state_dir = std::path::absolute(state_dir).unwrap_or_else(|_| state_dir.to_path_buf());
    [
        os::executable().map_or_else(
            |_| factory.to_owned(),
            |exe| exe.to_string_lossy().into_owned(),
        ),
        String::from("--quiet"),
        String::from("--state-dir"),
        state_dir.to_string_lossy().into_owned(),
    ]
}

fn jobs_dir_in(state_dir: &Path) -> anyhow::Result<PathBuf> {
    let output_dir = state_dir.join(JOBS_DIR);
    std::fs::create_dir_all(&output_dir)
        .with_context(|| format!("cannot create {}", output_dir.display()))?;
    Ok(output_dir)
}

pub(crate) fn list_for_doctors_launcher(
    global: &crate::cli::Global,
    state: Option<machines::job::State>,
    all: bool,
    temporary: &Path,
) -> anyhow::Result<ExitCode> {
    let dir = crate::logging::state_dir(global.state_dir.as_deref())?;
    let database = dir.join(crate::commands::DATABASE_FILE);
    if !database.try_exists()? {
        return Ok(ExitCode::from(crate::no_state::NO_STATE_EXIT));
    }
    let scratch = tempfile::tempdir_in(temporary)?;
    let mut opened = store::Store::open_untouched(&database, scratch.path())?;
    if opened.opened_by != store::OpenedBy::ThisBuild {
        return Ok(ExitCode::FAILURE);
    }
    let runner = jobs::job_runner()?;
    let jobs = Jobs::new(&mut opened.store, &*runner);
    list(&jobs, state, all, crate::now(), Output::of(global.json))
}

fn list(
    jobs: &Jobs<'_>,
    state: Option<machines::job::State>,
    all: bool,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let ended_shown = if all {
        EndedShown::All
    } else {
        EndedShown::Latest
    };
    let listed = jobs.list(state)?;
    out.show(&JobsListed::read(jobs, listed, ended_shown, now)?)?;
    Ok(ExitCode::SUCCESS)
}

fn executed(
    command: &JobCommand,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    (memory_reserve, slot_limits): (u64, BTreeMap<String, u32>),
    names_within: Option<NamesFactoriesWithin>,
    then_take: Option<UnitId>,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let _asked_by = span_naming_the_session().entered();
    let now = clock();
    let os = jobs::job_runner()?;
    let started_nothing = match command {
        JobCommand::Start { .. } => Some(("job start started nothing", "run the job")),
        JobCommand::Hold(_) => Some(("job hold held nothing", "hold the slot")),
        _ => None,
    };
    if let Some((nothing, meant)) = started_nothing
        && let Some(refused) = crate::up::no_manager_for_jobs(&*os, command.name(), nothing, meant)
    {
        anyhow::bail!(refused);
    }
    let mut store = open_store(state_dir, now)?;
    if let Some(unit) = then_take {
        then_take::check_there_is(&mut store, unit)?;
    }
    let policy = Policy {
        memory_reserve,
        slots: slot_limits,
        machine_file: Some(jobs::machine_file()),
        ..Policy::default()
    };
    let mut jobs = Jobs::new(&mut store, &*os).with_policy(policy);
    match command {
        JobCommand::Start {
            dir,
            env,
            pass,
            memory_max,
            memory_needed,
            slots,
            inside,
            stop_timeout,
            stay_awake,
            wait,
            poll,
            command,
        } => {
            let passed = passed_from_the_shell(pass, env, command, |name| std::env::var(name))
                .map_err(anyhow::Error::msg)?;
            let output_dir = jobs_dir_in(state_dir)?;
            let dir = match dir {
                Some(dir) => std::path::absolute(dir)
                    .with_context(|| format!("cannot resolve {}", dir.display()))?,
                None => std::env::current_dir().context("cannot read the current directory")?,
            };
            let request = Request {
                merge_check: false,
                sandbox: None,
                command: command.clone(),
                dir,
                env: job_env_naming_the_unit(env)
                    .into_iter()
                    .chain(passed)
                    .collect(),
                output_dir,
                memory_max: *memory_max,
                memory_needed: *memory_needed,
                slots: slots.clone(),
                stop_timeout: stop_timeout.unsigned_abs(),
                time_limit: None,
                tag: None,
            };
            let mut jobs = jobs
                .taking_slots(match inside {
                    Some(hold) => TakesSlots::InsideHold(JobId(*hold)),
                    None => TakesSlots::WhileItRuns,
                })
                .keeping_the_machine_awake(*stay_awake);
            let when_no_room = WhenNoRoom {
                wait: *wait,
                poll: *poll,
            };
            let job = match started(&mut jobs, &request, when_no_room, clock)? {
                Ok(job) => job,
                Err(signal) => return Ok(ended_by_signal(signal)),
            };
            out.show(&Launched {
                id: job.id,
                name: job.name.clone(),
                state: job.state.to_string(),
                output: job.spec.output.clone(),
            })?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Hold(asked) => hold::hold(asked, jobs, state_dir, clock, out),
        JobCommand::Release { id } => hold::release(*id, &mut jobs, clock, job_run::POLL, out),
        JobCommand::Run { command } => {
            let asked = Asked {
                command,
                dir: std::env::current_dir().context("cannot read the current directory")?,
                env: job_env_naming_the_unit(&[]),
                output_dir: jobs_dir_in(state_dir)?,
                first_run_need: first_run_need(&os.memory_total()),
                room_poll: jobs::DEFAULT_ROOM_POLL,
                poll: job_run::POLL,
                ended_by: &ending_signals()?,
                clock,
            };
            asked.run(&mut jobs, out)
        }
        JobCommand::List { state, all } => list(&jobs, *state, *all, now, out),
        JobCommand::Show { id } => {
            let (job, transitions) = jobs.show(JobId(*id))?;
            let running = RunningFor::of(&jobs, &job, now)?;
            let under_another_runner = jobs.under_another_runner(&job);
            out.show(&Shown {
                job,
                running,
                under_another_runner,
                transitions,
            })?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Earlier { command } => {
            out.show(&Earlier::read(&jobs, command, now)?)?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Stop { id, note } => {
            out.show(&Moved {
                job: jobs.stop_or_refuse(JobId(*id), OWNER_ACTOR, note, now)?,
                under_another_runner: None,
            })?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Observe { id: Some(id) } => {
            let job = jobs.observe(JobId(*id), now)?;
            out.show(&Moved {
                under_another_runner: jobs.under_another_runner(&job),
                job,
            })?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Observe { id: None } => {
            let observed = jobs.observe_all(now)?;
            out.show(&JobsListed::read(&jobs, observed, EndedShown::All, now)?)?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Wait {
            ids, timeout, poll, ..
        } => {
            let ids: BTreeSet<JobId> = ids.iter().copied().map(JobId).collect();
            let waited = wait_for_the_first(&mut jobs, &ids, *timeout, *poll, clock)?;
            let code = waited.exit_code();
            if std::env::var_os(lane::WF_UNIT).is_none() {
                heard_by_this_command(
                    state_dir,
                    &store,
                    waited.ended.iter().map(|job| job.id),
                    clock(),
                );
            }
            match (then_take, ids.len()) {
                (Some(unit), _) => {
                    let this_session = holder_running_this_command(&store)?;
                    let unit = UnitAfterTheWait::read(
                        &mut store,
                        unit,
                        &waited.ended,
                        &waited.running,
                        this_session.as_deref(),
                        clock(),
                    )?;
                    let mut shown = WaitedForTheFirst::read(&store, waited)?;
                    shown.unit = Some(unit);
                    out.show(&shown)?;
                }
                (None, 1) => {
                    for job in waited.ended.into_iter().chain(waited.running) {
                        out.show(&Waited {
                            job,
                            still_running_after: waited.gave_up_after,
                        })?;
                    }
                }
                (None, _) => out.show(&WaitedForTheFirst::read(&store, waited)?)?,
            }
            Ok(code)
        }
        JobCommand::Sweep => {
            out.show(&Swept(jobs.sweep()?))?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Room => {
            let room = jobs.room(now)?;
            let uncounted = Uncounted::among(&jobs)?;
            let dev_servers = DevServerInTheRoom::among(&jobs, &*os)?;
            let within = names_within.map(|names| move || names(state_dir));
            let elsewhere = named_elsewhere(&room, jobs.prefix(), within);
            out.show(
                &RoomShown::new(
                    room,
                    os.cores(),
                    os.admits(),
                    queue_in_log(state_dir, &Ps::default(), now),
                    jobs.prefix(),
                    now,
                )
                .naming(elsewhere)
                .with_dev_servers(dev_servers)
                .leaving_out(uncounted),
            )?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

#[derive(Clone, Copy)]
struct WhenNoRoom {
    wait: Option<SignedDuration>,
    poll: SignedDuration,
}

fn started(
    jobs: &mut Jobs<'_>,
    request: &Request,
    when_no_room: WhenNoRoom,
    clock: &dyn Fn() -> Timestamp,
) -> anyhow::Result<Result<Job, i32>> {
    let now = clock();
    let Some(patience) = when_no_room.wait else {
        return Ok(Ok(jobs.launch(request, OWNER_ACTOR, now)?));
    };
    let asking = Asking {
        patience,
        poll: when_no_room.poll,
        ended_by: &ending_signals()?,
        before_each_try: &|| {},
    };
    start_when_room(jobs, request, &asking, now, clock)
}

fn span_naming_the_session() -> tracing::Span {
    let var = |name: &str| std::env::var(name).ok();
    let lane::SessionIds {
        session, thread, ..
    } = lane::SessionIds::of(var);
    let unit = var(lane::WF_UNIT).and_then(|unit| unit.parse::<i64>().ok());
    tracing::info_span!("job_command", unit, session, thread)
}

pub struct Asking<'a> {
    pub patience: SignedDuration,
    pub poll: SignedDuration,
    pub ended_by: &'a Receiver<i32>,
    pub before_each_try: &'a dyn Fn(),
}

pub const SIGNALS_IGNORED_FIELD: &str = "SigIgn:";
pub const OWN_STATUS: &str = "/proc/self/status";

fn own_status() -> PathBuf {
    os::Admits::asked(std::env::var_os(os::ADMISSION_DIR_ENV))
        .apart_in()
        .map(|dir| Path::new(dir).join("proc"))
        .filter(|proc| proc.is_dir())
        .map_or_else(
            || PathBuf::from(OWN_STATUS),
            |proc| proc.join("self/status"),
        )
}

const IGNORED_BY_SH: &str = r#"
ignored=0
for signal do
    caught=no
    trap 'caught=yes' "$signal" || exit 1
    kill -"$signal" "$$" || exit 1
    if [ "$caught" = no ]; then
        ignored=$((ignored | (1 << (signal - 1))))
    fi
done
echo "$ignored"
"#;

fn ignored_by_shell(shell: &Path, signals: &[i32]) -> Option<u64> {
    let answer = Command::new(shell)
        .args(["-c", IGNORED_BY_SH, "sh"])
        .args(signals.iter().map(i32::to_string))
        .output()
        .ok()?;
    if !answer.status.success() {
        return None;
    }
    std::str::from_utf8(&answer.stdout)
        .ok()?
        .trim()
        .parse()
        .ok()
}

pub fn signals_ignored(status: &str) -> u64 {
    status
        .lines()
        .find_map(|line| line.strip_prefix(SIGNALS_IGNORED_FIELD))
        .and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok())
        .unwrap_or(0)
}

pub fn not_ignored(signals: &[i32], ignored: u64) -> Vec<i32> {
    signals
        .iter()
        .copied()
        .filter(|signal| {
            u32::try_from(signal - 1)
                .ok()
                .and_then(|bit| 1u64.checked_shl(bit))
                .is_none_or(|bit| ignored & bit == 0)
        })
        .collect()
}

fn signals_to_watch(status: &Path, shell: &Path) -> Vec<i32> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let asked = [SIGTERM, SIGINT, SIGHUP];
    let ignored = std::fs::read_to_string(status).map_or_else(
        |_| ignored_by_shell(shell, &asked).unwrap_or(0),
        |status| signals_ignored(&status),
    );
    not_ignored(&asked, ignored)
}

pub fn ending_signals() -> anyhow::Result<Receiver<i32>> {
    let watched = signals_to_watch(&own_status(), Path::new("sh"));
    let mut signals = signal_hook::iterator::Signals::new(watched)
        .context("cannot watch for the signals that end a wait for room")?;
    let (sent, ended_by) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for signal in signals.forever() {
            if sent.send(signal).is_err() {
                return;
            }
        }
    });
    Ok(ended_by)
}

pub fn ended_by_signal(signal: i32) -> ExitCode {
    ExitCode::from(u8::try_from(128 + signal).unwrap_or(u8::MAX))
}

pub fn no_room_within_wait(patience: SignedDuration) -> String {
    format!("no room within the {patience:#} of --wait")
}

pub fn interrupted_by(signal: i32) -> String {
    format!("interrupted by signal {signal}")
}

pub fn start_when_room(
    jobs: &mut Jobs<'_>,
    request: &Request,
    asking: &Asking<'_>,
    began: Timestamp,
    clock: &dyn Fn() -> Timestamp,
) -> anyhow::Result<Result<Job, i32>> {
    let caught = Cell::new(None);
    let withdrawn = || {
        let signal = asking.ended_by.try_recv().ok()?;
        caught.set(Some(signal));
        Some(interrupted_by(signal))
    };
    let mut wait = WaitForRoom::unless(&withdrawn);
    let mut now = began;
    loop {
        (asking.before_each_try)();
        let no_room = match jobs.launch_or_wait(request, OWNER_ACTOR, &mut wait, now) {
            Ok(job) => return Ok(Ok(job)),
            Err(jobs::Error::NoRoom(no_room)) => no_room,
            Err(withdrawn @ jobs::Error::Withdrawn(_)) => {
                return match caught.get() {
                    Some(signal) => Ok(Err(signal)),
                    None => Err(withdrawn.into()),
                };
            }
            Err(other) => return Err(other.into()),
        };
        lane::give_back_builds_for_room(jobs, &no_room, lane::DEFAULT_GIT_LIMIT);
        let left = asking.patience.saturating_sub(now.duration_since(began));
        if left <= SignedDuration::ZERO {
            wait.leave(&no_room_within_wait(asking.patience), now);
            return Err(jobs::Error::NoRoom(no_room).into());
        }
        let ended = asking
            .ended_by
            .recv_timeout(wait.asks_again_in(asking.poll).min(left).unsigned_abs());
        now = clock();
        match ended {
            Ok(signal) => {
                wait.leave(&interrupted_by(signal), now);
                return Ok(Err(signal));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                let why = "the watch for signals that end a wait for room stopped";
                wait.leave(why, now);
                anyhow::bail!(why);
            }
        }
    }
}

pub fn job_env(given: &[(String, String)]) -> BTreeMap<String, String> {
    from_this_shell(PASSED_THROUGH, given)
}

fn job_env_naming_the_unit(given: &[(String, String)]) -> BTreeMap<String, String> {
    from_this_shell(&[PASSED_THROUGH, &[lane::WF_UNIT]].concat(), given)
}

fn from_this_shell(names: &[&str], given: &[(String, String)]) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = names
        .iter()
        .filter_map(|key| {
            std::env::var(key)
                .ok()
                .map(|value| ((*key).to_owned(), value))
        })
        .collect();
    env.extend(given.iter().cloned());
    env
}

struct FirstEnded {
    ended: Vec<Job>,
    running: Vec<Job>,
    gave_up_after: Option<SignedDuration>,
}

impl FirstEnded {
    fn exit_code(&self) -> ExitCode {
        ExitCode::from(match self.ended.first() {
            None => WAIT_TIMED_OUT,
            Some(job) => match &job.ending {
                Some(ending) if ending.succeeded() => WAIT_SUCCEEDED,
                _ => WAIT_ENDED_OTHERWISE,
            },
        })
    }
}

fn wait_for_the_first(
    jobs: &mut Jobs<'_>,
    ids: &BTreeSet<JobId>,
    timeout: Option<SignedDuration>,
    poll: SignedDuration,
    clock: &dyn Fn() -> Timestamp,
) -> anyhow::Result<FirstEnded> {
    let started = clock();
    loop {
        let mut seen = Vec::new();
        for id in ids {
            seen.push(jobs.observe(*id, clock())?);
        }
        let (mut ended, running): (Vec<Job>, Vec<Job>) =
            seen.into_iter().partition(|job| job.state.is_final());
        let gave_up_after = timeout
            .filter(|timeout| ended.is_empty() && clock().duration_since(started) >= *timeout);
        if ended.is_empty() && gave_up_after.is_none() {
            for job in &running {
                jobs.refuse_one_under_another_runner(job)?;
            }
            std::thread::sleep(poll.unsigned_abs());
            continue;
        }
        for job in &running {
            jobs.stop_following(job.id);
        }
        ended.sort_by_key(|job| job.ended_at);
        return Ok(FirstEnded {
            ended,
            running,
            gave_up_after,
        });
    }
}

#[derive(Debug, Serialize)]
struct Launched {
    id: JobId,
    name: JobName,
    state: String,
    output: PathBuf,
}

impl Render for Launched {
    fn human(&self) -> String {
        format!(
            "started job {} as {}\noutput: {}",
            self.id,
            self.name,
            self.output.display()
        )
    }
}

fn describe(job: &Job) -> String {
    let mut line = format!("job {} ({}): {}", job.id, job.name, job.state);
    if let Some(ending) = &job.ending {
        line.push_str(&format!(", {}", ending.ended));
    }
    line
}

#[derive(Debug, Serialize)]
struct Moved {
    #[serde(flatten)]
    job: Job,
    #[serde(skip_serializing_if = "Option::is_none")]
    under_another_runner: Option<UnderAnotherRunner>,
}

impl Render for Moved {
    fn human(&self) -> String {
        let job = describe(&self.job);
        match &self.under_another_runner {
            Some(under) => format!("{job}\n{under}"),
            None => job,
        }
    }
}

#[derive(Debug, Serialize)]
struct Waited {
    job: Job,
    #[serde(skip_serializing_if = "Option::is_none")]
    still_running_after: Option<SignedDuration>,
}

impl Render for Waited {
    fn human(&self) -> String {
        match self.still_running_after {
            None => describe(&self.job),
            Some(after) => format!(
                "job {} ({}) is still {} after {after:#}",
                self.job.id, self.job.name, self.job.state
            ),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct EndedJob {
    pub job: Job,
    pub output_tail: String,
    #[serde(skip)]
    pub in_words: String,
}

impl EndedJob {
    pub fn read(store: &store::Store, job: Job) -> Result<EndedJob, lane::Error> {
        let how = lane::how_it_ended(store, &job)?;
        let in_words = how.in_words();
        let (lane::JobNow::Ended { output_tail, .. } | lane::JobNow::Running { output_tail, .. }) =
            how;
        Ok(EndedJob {
            job,
            output_tail,
            in_words,
        })
    }
}

#[derive(Debug, Serialize)]
struct WaitedForTheFirst {
    ended: Vec<EndedJob>,
    still_running: Vec<Job>,
    #[serde(skip_serializing_if = "Option::is_none")]
    still_running_after: Option<SignedDuration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unit: Option<UnitAfterTheWait>,
}

impl WaitedForTheFirst {
    fn read(store: &store::Store, waited: FirstEnded) -> anyhow::Result<WaitedForTheFirst> {
        let ended = waited
            .ended
            .into_iter()
            .map(|job| EndedJob::read(store, job))
            .collect::<Result<_, lane::Error>>()?;
        Ok(WaitedForTheFirst {
            ended,
            still_running: waited.running,
            still_running_after: waited.gave_up_after,
            unit: None,
        })
    }
}

impl Render for WaitedForTheFirst {
    fn human(&self) -> String {
        let running = match self.still_running.as_slice() {
            [] => String::from("none"),
            running => running
                .iter()
                .map(|job| format!("job {} ({})", job.id, job.name))
                .collect::<Vec<_>>()
                .join(", "),
        };
        let mut parts: Vec<String> = self
            .ended
            .iter()
            .map(|ended| ended.in_words.trim_end().to_owned())
            .collect();
        parts.extend(
            self.still_running_after
                .map(|after| format!("no job ended within {after:#}")),
        );
        parts.push(format!("still running: {running}"));
        parts.extend(self.unit.as_ref().map(UnitAfterTheWait::in_words));
        parts.join("\n\n")
    }
}

#[derive(Debug, Serialize)]
struct Shown {
    job: Job,
    #[serde(skip_serializing_if = "Option::is_none")]
    running: Option<RunningFor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    under_another_runner: Option<UnderAnotherRunner>,
    transitions: Vec<Transition>,
}

impl Render for Shown {
    fn human(&self) -> String {
        let job = &self.job;
        let mut lines = vec![
            describe(job),
            format!("command: {}", job.spec.command.join(" ")),
            format!("dir: {}", job.spec.dir.display()),
            format!("output: {}", job.spec.output.display()),
            format!("launched: {}", job.launched_at),
            format!("job runner: {}", job.started_under()),
        ];
        if !job.spec.env_names.is_empty() {
            lines.push(format!(
                "given the variables: {}",
                job.spec.env_names.join(", ")
            ));
        }
        if let Some(held_for) = &job.spec.held_for {
            lines.push(format!(
                "holds {} for {held_for}",
                job.spec.slots.join(", ")
            ));
        }
        if let Some(hold) = &job.spec.inside_hold {
            lines.push(format!("inside the hold {hold}"));
        }
        if !job.spec.added_to_path.is_empty() {
            let added = job.spec.added_to_path.iter();
            let added: Vec<String> = added.map(|dir| dir.display().to_string()).collect();
            lines.push(format!(
                "added at the end of its PATH: {}",
                added.join(", ")
            ));
        }
        if let Some(under) = &self.under_another_runner {
            lines.push(format!("not followed: {under}"));
        }
        if let Some(running) = &self.running {
            lines.push(format!("running: {}", running.in_words()));
        }
        if let Some(weight) = job.spec.cpu_weight {
            lines.push(format!(
                "processor weight: {weight}, where other jobs have {}",
                jobs::USUAL_CPU_WEIGHT
            ));
        }
        if let Some(ended_at) = job.ended_at {
            lines.push(format!("ended: {ended_at}"));
        }
        if let (Some(ran), Some(slept)) = (job.ran(), worth_telling(job.asleep_in_all())) {
            lines.push(format!(
                "ran: {}, not counting {} the machine slept",
                since_in_words(ran),
                since_in_words(slept)
            ));
        }
        if let Some(ending) = &job.ending {
            let mut usage = Vec::new();
            if let Some(peak) = ending.memory_peak {
                usage.push(format!(
                    "memory peak {peak} bytes with the files the system kept in memory for it"
                ));
            }
            if let Some(held) = ending.memory_held_peak {
                usage.push(format!("held at most {held} bytes without them"));
            }
            if let Some(cpu) = ending.cpu_ns {
                usage.push(format!(
                    "cpu {:#}",
                    SignedDuration::from_nanos(cpu_nanos(cpu))
                ));
            }
            if !usage.is_empty() {
                lines.push(format!("used: {}", usage.join(", ")));
            }
        }
        lines.push(String::new());
        let mut rows = vec![[
            String::from("AT"),
            String::from("ACTOR"),
            String::from("TRANSITION"),
            String::from("NOTE"),
        ]];
        for transition in &self.transitions {
            rows.push([
                transition.at.to_string(),
                transition.actor.clone(),
                format!(
                    "{} --{}--> {}",
                    transition.from, transition.event, transition.to
                ),
                transition.note.clone(),
            ]);
        }
        lines.push(table(&rows));
        lines.join("\n")
    }
}

fn cpu_nanos(cpu: u64) -> i64 {
    i64::try_from(cpu).unwrap_or(i64::MAX)
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Swept(Vec<JobName>);

impl Render for Swept {
    fn human(&self) -> String {
        if self.0.is_empty() {
            String::from("nothing to sweep")
        } else {
            self.0
                .iter()
                .map(|name| format!("swept {name}"))
                .collect::<Vec<_>>()
                .join("\n")
        }
    }
}

#[cfg(test)]
mod tests {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};

    use super::{Shown, not_ignored, signals_ignored, signals_to_watch};
    use crate::output::Render;

    const UNDER_NOHUP: &str = "Name:\twf\nSigBlk:\t0000000000000000\nSigIgn:\t0000000000000001\nSigCgt:\t0000000000004002\n";

    #[test]
    fn the_signals_a_process_ignores_are_read_from_its_status() {
        assert_eq!(signals_ignored(UNDER_NOHUP), 1);
        assert_eq!(signals_ignored("SigIgn:\t0000000000004003\n"), 0x4003);
        assert_eq!(signals_ignored("Name:\twf\n"), 0);
        assert_eq!(signals_ignored("SigIgn:\tnot hex\n"), 0);
    }

    #[test]
    fn without_proc_or_a_shell_watch_all_three_signals() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            signals_to_watch(&dir.path().join("status"), &dir.path().join("sh")),
            [SIGTERM, SIGINT, SIGHUP]
        );
    }

    #[test]
    fn the_shell_can_inherit_all_three_ignored_signals_together() {
        let dir = tempfile::tempdir().unwrap();
        let shell = dir.path().join("sh");
        os::write_program(
            &shell,
            "#!/bin/sh\ntrap '' HUP INT TERM\nexec /bin/sh \"$@\"\n",
        )
        .unwrap();
        assert!(signals_to_watch(&dir.path().join("status"), &shell).is_empty());
    }

    #[test]
    fn job_show_names_the_weight_only_of_a_job_that_has_one() {
        let dir = tempfile::tempdir().unwrap();
        let os = test_services::Scripted::new();
        let mut store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let mut jobs = jobs::Jobs::new(&mut store, &os);
        let mut shown = |merge_check: bool| {
            let request = jobs::Request {
                sandbox: None,
                command: vec![String::from("run-suite")],
                dir: dir.path().to_path_buf(),
                env: std::collections::BTreeMap::new(),
                output_dir: dir.path().to_path_buf(),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                merge_check,
                stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
                time_limit: None,
                tag: None,
            };
            let job = jobs
                .launch(&request, "test", jiff::Timestamp::UNIX_EPOCH)
                .unwrap();
            let (job, transitions) = jobs.show(job.id).unwrap();
            Shown {
                job,
                running: None,
                under_another_runner: None,
                transitions,
            }
            .human()
        };
        let merges = shown(true);
        assert!(
            merges.contains("\nprocessor weight: 400, where other jobs have 100\n"),
            "{merges}"
        );
        let other = shown(false);
        assert!(!other.contains("weight"), "{other}");
    }

    #[test]
    fn job_show_lists_the_folders_added_to_the_path_of_the_job_and_nothing_when_none_was() {
        let dir = tempfile::tempdir().unwrap();
        let os = test_services::Scripted::new();
        let mut store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let mut jobs = jobs::Jobs::new(&mut store, &os);
        let mut shown = || {
            let request = jobs::Request {
                sandbox: None,
                command: vec![String::from("run-suite")],
                dir: dir.path().to_path_buf(),
                env: [(String::from("PATH"), String::from("/usr/bin"))].into(),
                output_dir: dir.path().to_path_buf(),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                merge_check: false,
                stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
                time_limit: None,
                tag: None,
            };
            let job = jobs
                .launch(&request, "test", jiff::Timestamp::UNIX_EPOCH)
                .unwrap();
            let (job, transitions) = jobs.show(job.id).unwrap();
            Shown {
                job,
                running: None,
                under_another_runner: None,
                transitions,
            }
            .human()
        };
        let none = shown();
        assert!(!none.contains("added at the end"), "{none}");
        os.add_to_every_path("/made-up/one");
        os.add_to_every_path("/usr/bin");
        os.add_to_every_path("/made-up/two");
        let added = shown();
        assert!(
            added.contains("\nadded at the end of its PATH: /made-up/one, /made-up/two\n"),
            "{added}"
        );
    }

    #[test]
    fn a_wait_under_nohup_is_not_ended_by_a_hangup_and_still_is_by_the_rest() {
        let asked = [SIGTERM, SIGINT, SIGHUP];
        assert_eq!(
            not_ignored(&asked, signals_ignored(UNDER_NOHUP)),
            [SIGTERM, SIGINT]
        );
        assert_eq!(not_ignored(&asked, 0), asked);
        assert_eq!(
            not_ignored(&asked, signals_ignored("SigIgn:\t0000000000000003\n")),
            [SIGTERM]
        );
    }
}
