use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::Context;
use jiff::civil::{DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use lane::{Fate, Keeper, Kept, Preview, PutBack};
use machines::unit::State;
use os::{Installed, JobName, Lingering, Os, Service};
use serde::Serialize;
use store::Store;
use tracker::Run;

use crate::output::Render;

pub const KEEPER_OUTPUT: &str = "keeper.out";
pub const KEEP_EVERY: SignedDuration = SignedDuration::from_secs(2);
pub const SERVICE_DIR_ENV: &str = "WF_SERVICE_DIR";
pub const PREVIEW_DIR_PREFIX: &str = ".up-preview-";
pub const PREVIEW_HOLDER: &str = "up-preview";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Until {
    In(SignedDuration),
    At(Time),
    On(DateTime),
    Exactly(Timestamp),
    Never,
}

pub const NO_STOP_TIME: &str = "none";

pub fn parse_until(text: &str) -> Result<Until, String> {
    if text == NO_STOP_TIME {
        return Ok(Until::Never);
    }
    if let Ok(instant) = Timestamp::from_str(text) {
        return Ok(Until::Exactly(instant));
    }
    if let Ok(on) = DateTime::from_str(text) {
        return Ok(Until::On(on));
    }
    if let Ok(at) = Time::from_str(text) {
        return Ok(Until::At(at));
    }
    match SignedDuration::from_str(text) {
        Ok(after) if after > SignedDuration::ZERO => Ok(Until::In(after)),
        _ => Err(format!(
            "{text:?} is not a stop time: give a time of day such as 07:30, a date and time such as 2026-12-10T07:30, a length such as 8h, or none"
        )),
    }
}

impl Until {
    pub fn stop_time(self, now: Timestamp, zone: &TimeZone) -> Result<tracker::StopTime, String> {
        let wrong = |error: jiff::Error| format!("cannot place the stop time: {error}");
        let at = match self {
            Until::Never => return Ok(tracker::StopTime::Clear),
            Until::Exactly(instant) => Ok(instant),
            Until::In(after) => now.checked_add(after).map_err(wrong),
            Until::On(on) => Ok(on
                .to_zoned_datetime(zone.clone())
                .map_err(wrong)?
                .timestamp()),
            Until::At(at) => {
                let today = now.to_zoned_datetime(zone.clone()).date().to_datetime(at);
                let first = today
                    .to_zoned_datetime(zone.clone())
                    .map_err(wrong)?
                    .timestamp();
                if first > now {
                    return Ok(tracker::StopTime::At(first));
                }
                let tomorrow = today
                    .checked_add(jiff::Span::new().days(1))
                    .map_err(wrong)?;
                Ok(tomorrow
                    .to_zoned_datetime(zone.clone())
                    .map_err(wrong)?
                    .timestamp())
            }
        };
        at.map(tracker::StopTime::At)
    }
}

pub fn only(labels: &[String]) -> Result<tracker::Only, String> {
    match labels {
        [] => Ok(tracker::Only::Keep),
        [every] if every == tracker::EVERY_LABEL => Ok(tracker::Only::Every),
        _ if labels.iter().any(|label| label == tracker::EVERY_LABEL) => Err(format!(
            "--only {} takes units with any labels, so give it alone, not beside --only {}",
            tracker::EVERY_LABEL,
            labels
                .iter()
                .filter(|label| *label != tracker::EVERY_LABEL)
                .cloned()
                .collect::<Vec<_>>()
                .join(" --only ")
        )),
        _ => Ok(tracker::Only::Labels(labels.to_vec())),
    }
}

pub fn parse_grace(text: &str) -> Result<SignedDuration, String> {
    match SignedDuration::from_str(text) {
        Ok(grace) if grace >= SignedDuration::ZERO => Ok(grace),
        _ => Err(format!(
            "{text:?} is not a grace period: give a length such as 20m, or 0s for none"
        )),
    }
}

pub fn parse_when_quiet(text: &str) -> Result<SignedDuration, String> {
    match SignedDuration::from_str(text) {
        Ok(limit) if limit > SignedDuration::ZERO => Ok(limit),
        _ => Err(format!(
            "{text:?} is not a time to wait: give how long up may wait for a quiet moment, such as 2h"
        )),
    }
}

pub fn warn_about_older_wf() {
    let Some(ran) = os::version_on_path("wf") else {
        return;
    };
    let schema = store::SCHEMA_VERSION;
    let reason = if ran.succeeded() {
        let Some(supported) = ran
            .stdout
            .trim()
            .strip_prefix("wf wfactory ")
            .and_then(|text| text.strip_suffix(')'))
            .and_then(|text| text.rsplit_once(" (store schema "))
            .and_then(|(_, version)| version.parse::<i64>().ok())
        else {
            return;
        };
        if supported >= schema {
            return;
        }
        format!(
            "wf on the PATH understands store schema {supported} and cannot open schema {schema}"
        )
    } else if ran.stderr.contains("unexpected argument '--version'") {
        format!("wf on the PATH does not report its version and may not open store schema {schema}")
    } else {
        return;
    };
    let install = store::install_wf(store::WFACTORY_REV);
    tracing::warn!(name: "up.older_wf", "{reason}. Upgrade wf with\n{install}\n");
}

pub fn keeper_name(store: &Store) -> Result<JobName, os::BadName> {
    keeper_of(store.id())
}

fn keeper_of(store: uuid::Uuid) -> Result<JobName, os::BadName> {
    let prefix = jobs::name_prefix(&store.to_string());
    let tail = prefix
        .strip_prefix("wf-")
        .unwrap_or(&prefix)
        .trim_end_matches('-');
    JobName::new(format!("wf-keeper-{tail}"))
}

pub struct KeeperService<'a> {
    pub factory: &'a str,
    pub exe: &'a str,
    pub state_dir: &'a Path,
    pub root: &'a Path,
    pub env: BTreeMap<String, String>,
}

impl KeeperService<'_> {
    pub fn service(&self, name: JobName) -> Service {
        let mut env = self.env.clone();
        if let Some(dir) = std::env::var_os(SERVICE_DIR_ENV) {
            env.insert(
                SERVICE_DIR_ENV.to_owned(),
                dir.to_string_lossy().into_owned(),
            );
        }
        Service {
            name,
            description: format!(
                "wfactory keeper of {} in {}",
                self.factory,
                self.root.display()
            ),
            command: vec![
                self.exe.to_owned(),
                String::from("--state-dir"),
                self.state_dir.to_string_lossy().into_owned(),
                String::from("keep"),
            ],
            dir: self.root.to_path_buf(),
            env,
            output: self.state_dir.join(KEEPER_OUTPUT),
        }
    }
}

pub const NOT_SETTINGS: [&str; 3] = ["PATH", "HOME", SERVICE_DIR_ENV];
const HIDDEN: &str = "(hidden)";
const SECRET_ENDINGS: [&str; 4] = ["TOKEN", "KEY", "SECRET", "PASSWORD"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SettingChange {
    pub name: String,
    pub was: Option<String>,
    pub now: Option<String>,
    pub hidden: bool,
}

pub fn setting_changes(
    was: &BTreeMap<String, String>,
    now: &BTreeMap<String, String>,
) -> Vec<SettingChange> {
    let names: BTreeSet<&String> = was.keys().chain(now.keys()).collect();
    names
        .into_iter()
        .filter(|name| !NOT_SETTINGS.contains(&name.as_str()) && was.get(*name) != now.get(*name))
        .map(|name| {
            let hidden = SECRET_ENDINGS.iter().any(|ending| name.ends_with(ending));
            let shown = |value: &String| {
                if hidden {
                    HIDDEN.to_owned()
                } else {
                    value.clone()
                }
            };
            SettingChange {
                name: name.clone(),
                was: was.get(name).map(shown),
                now: now.get(name).map(shown),
                hidden,
            }
        })
        .collect()
}

fn setting_lines(changes: &[SettingChange]) -> String {
    let shown = |value: &Option<String>, hidden: bool| match value {
        Some(value) if hidden => value.clone(),
        Some(value) => format!("{value:?}"),
        None => String::from("unset"),
    };
    changes
        .iter()
        .map(|change| {
            format!(
                "\n  {}: {} in the run, {} now",
                change.name,
                shown(&change.was, change.hidden),
                shown(&change.now, change.hidden)
            )
        })
        .collect()
}

pub fn unnamed_changes(changes: &[SettingChange], named: &[String]) -> Vec<SettingChange> {
    changes
        .iter()
        .filter(|change| change.was.is_some() && !named.contains(&change.name))
        .cloned()
        .collect()
}

pub fn how_to_settle(factory: &str, keeper: &JobName, unnamed: &[SettingChange]) -> String {
    let (hidden, printed): (Vec<_>, Vec<_>) = unnamed.iter().partition(|setting| setting.hidden);
    let mut lines = Vec::new();
    if !printed.is_empty() {
        let mut keep = vec![String::from("env")];
        keep.extend(printed.iter().map(|setting| {
            let was = setting.was.as_deref().unwrap_or_default();
            format!("{}={was}", setting.name)
        }));
        keep.extend([factory.to_owned(), String::from("up")]);
        lines.push(format!(
            "To keep what the run has, run up with it set, as in: {}",
            lane::shell_join(&keep)
        ));
    }
    if !hidden.is_empty() {
        let names = hidden
            .iter()
            .map(|setting| setting.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let start = if printed.is_empty() {
            format!("To keep what the run has, set {names} before {factory} up")
        } else {
            format!("That command leaves out {names}: set that too")
        };
        lines.push(format!(
            "{start}, to the value the run was started with. It is not printed here; the keeper's service file holds it, and systemctl --user cat {} prints that file with every value in it",
            keeper.systemd_unit()
        ));
    }
    let change: Vec<String> = unnamed
        .iter()
        .flat_map(|setting| [String::from("--change-setting"), setting.name.clone()])
        .collect();
    lines.push(format!(
        "To change it on purpose, or when the factory's own code now sets it otherwise, add: {}",
        lane::shell_join(&change)
    ));
    lines.join("\n")
}

pub fn settings_refused(unnamed: &[SettingChange], how_to_settle: &str) -> String {
    format!(
        "up changed nothing: the open run has settings that this up would change:{}\n{how_to_settle}",
        setting_lines(unnamed)
    )
}

pub fn open_runs_keeper(state_dir: &Path) -> anyhow::Result<Option<JobName>> {
    let live = state_dir.join(crate::commands::DATABASE_FILE);
    if !live.exists() {
        return Ok(None);
    }
    let store = Store::id_while_a_run_is_open(&live).with_context(|| {
        format!(
            "up changed nothing: it could not read from {} whether a run is open",
            live.display()
        )
    })?;
    Ok(store.map(keeper_of).transpose()?)
}

pub fn changes_to_the_keepers(
    os: &dyn Os,
    keeper: &JobName,
    now: &BTreeMap<String, String>,
) -> anyhow::Result<Vec<SettingChange>> {
    let was = os
        .service_env(keeper)
        .context("up changed nothing: it could not read the settings the open run has")?;
    Ok(was.map_or_else(Vec::new, |was| setting_changes(&was, now)))
}

pub fn systemd() -> os::Systemd {
    match std::env::var_os(SERVICE_DIR_ENV) {
        Some(dir) => os::Systemd::new().with_runtime_systemd_unit_dir(PathBuf::from(dir)),
        None => os::Systemd::new(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeeperStarted {
    pub installed: Installed,
    pub restarted: bool,
}

pub fn start_keeper(
    os: &dyn Os,
    service: &Service,
    run: &Run,
    build: &os::Build,
) -> anyhow::Result<KeeperStarted> {
    let installed = os.install_service(service)?;
    let restarted = installed == Installed::Changed || !run.on_build(build);
    os.start_service(&service.name, restarted)?;
    Ok(KeeperStarted {
        installed,
        restarted,
    })
}

#[derive(Debug, Serialize)]
pub struct UpLine {
    pub run: Run,
    pub new: bool,
    pub keeper: String,
    pub installed: &'static str,
    pub lingering: Lingering,
    pub build: os::Build,
    pub moves: bool,
    pub unit_scopes: Vec<String>,
    pub no_stack_lander: bool,
    pub settings: Vec<SettingChange>,
    pub in_flight: Vec<Preview>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sign_ins: Vec<SignInLine>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub way_back: Option<crate::way_back::WayBack>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_way_back: Option<String>,
    #[serde(skip)]
    pub now: Timestamp,
}

pub const NO_STACK_LANDER: &str = "this run keeps no stack lander: finished pull requests land only while one runs, so unless another machine's run keeps it or it was started by hand, run up --stack-lander here";

#[derive(Debug, Serialize)]
pub struct InFlightLine {
    pub build: os::Build,
    pub run_build: Option<os::Build>,
    pub moves: bool,
    pub settings: Vec<SettingChange>,
    #[serde(skip)]
    pub how_to_settle: Option<String>,
    pub hands_back: usize,
    pub diverges: usize,
    pub cannot_tell: usize,
    pub in_flight: Vec<Preview>,
    pub lingering: Lingering,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sign_ins: Vec<SignInLine>,
    #[serde(skip)]
    pub now: Timestamp,
}

#[derive(Default)]
pub struct InFlight {
    pub run: Option<Run>,
    pub settings: Vec<SettingChange>,
    pub units: Vec<Preview>,
    pub grants: Vec<tracker::Grant>,
}

impl InFlightLine {
    pub fn held_up(&self) -> usize {
        self.hands_back + self.diverges + self.cannot_tell
    }

    pub fn telling_how_to_settle(self, how_to_settle: Option<String>) -> InFlightLine {
        InFlightLine {
            how_to_settle,
            ..self
        }
    }
}

impl InFlight {
    pub fn moves(&self, build: &os::Build) -> bool {
        !self.run.as_ref().is_some_and(|run| run.on_build(build))
    }

    pub fn hands_back(&self) -> usize {
        self.units
            .iter()
            .filter(|unit| unit.holds_up_a_move() && unit.fate.hands_back())
            .count()
    }

    pub fn diverges(&self) -> usize {
        self.units
            .iter()
            .filter(|unit| unit.holds_up_a_move() && unit.fate.diverges())
            .count()
    }

    pub fn holds_up(&self) -> usize {
        self.units
            .iter()
            .filter(|unit| unit.holds_up_a_move())
            .count()
    }

    pub fn line(
        self,
        build: os::Build,
        lingering: Lingering,
        sign_ins: Vec<SignInLine>,
        now: Timestamp,
    ) -> InFlightLine {
        InFlightLine {
            moves: self.moves(&build),
            hands_back: self.hands_back(),
            diverges: self.diverges(),
            cannot_tell: self.holds_up() - self.hands_back() - self.diverges(),
            how_to_settle: None,
            run_build: self
                .run
                .as_ref()
                .and_then(|run| run.build.as_ref().map(|run| run.build.clone())),
            build,
            settings: self.settings,
            in_flight: self.units,
            lingering,
            sign_ins,
            now,
        }
    }
}

pub const LOOKS_FOR_QUIET_EVERY: SignedDuration = SignedDuration::from_secs(30);

pub fn when_quiet(
    (mut seen, mut looked_at): (InFlight, Timestamp),
    look: &dyn Fn() -> anyhow::Result<InFlight>,
    give_up_at: Timestamp,
    clock: &dyn lane::Clock,
) -> anyhow::Result<(InFlight, tracker::Waited)> {
    let mut waited = tracker::Waited::default();
    let mut said = String::new();
    loop {
        waited.saw(seen.run.as_ref(), looked_at);
        let now = clock.now();
        let left = give_up_at.duration_since(now);
        if waited.stopped(seen.run.as_ref(), now).is_some()
            || seen.holds_up() == 0
            || left <= SignedDuration::ZERO
        {
            return Ok((seen, waited));
        }
        let in_the_way = seen
            .units
            .iter()
            .filter(|unit| unit.holds_up_a_move())
            .map(in_the_way)
            .collect::<Vec<_>>()
            .join(", ");
        if in_the_way != said {
            tracing::info!(
                name: "up.waiting",
                in_the_way,
                give_up_at = %give_up_at,
                "up waits until {give_up_at} for {in_the_way}"
            );
            said = in_the_way;
        }
        clock.sleep(left.min(LOOKS_FOR_QUIET_EVERY));
        let looking_at = clock.now();
        match look() {
            Ok(looked) => (seen, looked_at) = (looked, looking_at),
            Err(error) if clock.now() < give_up_at => {
                tracing::warn!(name: "up.look_failed", why = %format!("{error:#}"), "up.look_failed");
            }
            Err(error) => return Err(error),
        }
    }
}

pub const LANES_MOVE_WITHIN: SignedDuration = SignedDuration::from_mins(1);
const LOOKS_AT_THE_LANES_EVERY: SignedDuration = SignedDuration::from_secs(1);

pub fn why_claims_are_held(first: &InFlight, build: &os::Build) -> String {
    if first.moves(build) {
        return format!("up waits to move the run onto wf build {build}");
    }
    let named: Vec<&str> = first
        .settings
        .iter()
        .map(|change| change.name.as_str())
        .collect();
    format!(
        "up waits to change the run's settings ({})",
        named.join(", ")
    )
}

pub fn wait_for_the_lanes_to_move(
    store: &mut Store,
    os: &dyn Os,
    opened: &Run,
    build: &os::Build,
    clock: &dyn lane::Clock,
) -> anyhow::Result<()> {
    let watch = lane::Stopwatch::start(clock);
    loop {
        let run = tracker::Runs::new(store).get(opened.id)?;
        let moved =
            run.on_build(build) && lane::lanes_left_from_before_the_move(store, os, &run)? == 0;
        if moved || run.ended_at.is_some() {
            return Ok(());
        }
        if watch.elapsed(clock) >= LANES_MOVE_WITHIN {
            anyhow::bail!(
                "the keeper did not move every lane onto wf build {build} within {LANES_MOVE_WITHIN:#}"
            );
        }
        clock.sleep(LOOKS_AT_THE_LANES_EVERY);
    }
}

fn in_the_way(unit: &Preview) -> String {
    let owner = if unit.waits_on_owner {
        ", which goes on only once the owner acts"
    } else {
        ""
    };
    format!("unit {} {:?}{owner}", unit.unit, unit.title)
}

pub enum Upped {
    Opened(Box<UpLine>),
    Previewed(InFlightLine),
    HeldUp(InFlightLine),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitedForQuiet {
    No,
    WhileLanesClaimed,
    WhileClaimsWereHeld,
}

impl WaitedForQuiet {
    pub fn asked_by(args: &crate::cli::UpArgs) -> WaitedForQuiet {
        match (args.when_quiet, args.hold_claims) {
            (None, _) => WaitedForQuiet::No,
            (Some(_), false) => WaitedForQuiet::WhileLanesClaimed,
            (Some(_), true) => WaitedForQuiet::WhileClaimsWereHeld,
        }
    }
}

pub fn hand_back_refused(held_up: usize, waited: WaitedForQuiet) -> String {
    let gave_up = "up gave up waiting for a quiet moment and changed nothing";
    let (moved, wait) = match waited {
        WaitedForQuiet::No => (
            "up changed nothing",
            "have up wait for them with --when-quiet 2h",
        ),
        WaitedForQuiet::WhileLanesClaimed => (
            gave_up,
            "wait again with --when-quiet and --hold-claims, so that lanes claim nothing new meanwhile",
        ),
        WaitedForQuiet::WhileClaimsWereHeld => (gave_up, "wait longer with --when-quiet"),
    };
    let units = match held_up {
        1 => String::from("1 unit in flight"),
        n => format!("{n} units in flight"),
    };
    format!(
        "{moved}: on this wf build with these settings {units} would be handed back and start over, losing the work of its session or review, or diverge and go stuck, or cannot be told apart from one that would, as listed above. Run up again with --hand-back to go on anyway, or {wait}"
    )
}

pub fn unrunnable_requirement(command: &str, path: Option<&str>) -> Option<String> {
    let shown_path = path.unwrap_or("<unset>");
    Some(match os::find_program(Path::new(command), path) {
        os::FoundProgram::Runnable => return None,
        os::FoundProgram::NotExecutable(found) => format!(
            "up started nothing: the factory requires {command}, and {} on the PATH the keeper gets ({shown_path}) is not executable. Run chmod +x {}, or put an executable {command} earlier on that PATH",
            found.display(),
            found.display()
        ),
        os::FoundProgram::Nowhere => format!(
            "up started nothing: the factory requires {command}, and no executable {command} is on the PATH the keeper gets ({shown_path}). Run up from a shell whose PATH has it, such as a login shell, or give the factory .env(\"PATH\", ...) with the directory that holds {command}"
        ),
    })
}

pub fn missing_github_sign_in(host: &str) -> String {
    format!(
        "up started nothing: the factory's lanes work with GitHub, and gh holds no sign-in for {host} that they can use. Run gh auth login --hostname {host}, then up again. A GH_TOKEN set only in this shell does not reach the lanes"
    )
}

pub const SIGN_IN_WARNED_AHEAD: SignedDuration = SignedDuration::from_hours(7 * 24);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SignInLine {
    pub provider: lane::Plan,
    pub signed_in: bool,
    pub ends_at: Option<Timestamp>,
    pub says: String,
}

impl SignInLine {
    pub fn of(
        provider: lane::Plan,
        sign_in: lane::WorkerSignIn,
        stop: Option<Timestamp>,
        now: Timestamp,
    ) -> Option<SignInLine> {
        let name = provider.name();
        let found = if sign_in.signed_in {
            let ends_at = sign_in.ends_at?;
            let week = now
                .saturating_add(SIGN_IN_WARNED_AHEAD)
                .unwrap_or(Timestamp::MAX);
            if ends_at >= stop.unwrap_or(week) {
                return None;
            }
            let before = match stop {
                _ if ends_at <= now => "so its lanes may start no session",
                Some(_) => "before the run stops",
                None => "within a week, and the run has no stop time",
            };
            format!(
                "the sign-in of {name} ends at {}, {before}",
                local_time(ends_at)
            )
        } else {
            format!("{name} is not signed in where the lanes run, so its lanes will pause")
        };
        Some(SignInLine {
            provider,
            signed_in: sign_in.signed_in,
            ends_at: sign_in.ends_at,
            says: format!("warning: {found}: {}", provider.how_to_sign_in()),
        })
    }
}

pub(crate) fn local_time(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%Y-%m-%d %H:%M %Z")
        .to_string()
}

fn sign_in_lines(sign_ins: &[SignInLine]) -> String {
    sign_ins
        .iter()
        .map(|line| format!("\n{}", line.says))
        .collect()
}

pub const PREVIEW_FAILED: &str = "up could not replay the units in flight to say which this wf build would hand back, so it moved nothing; run up again with --hand-back to move without knowing";

impl Render for InFlightLine {
    fn human(&self) -> String {
        let mut text = if !self.moves && !self.settings.is_empty() {
            let fare = if self.in_flight.is_empty() {
                "no unit is in flight"
            } else {
                "the units in flight then fare so:"
            };
            format!(
                "the run is on wf build {} already, so up moves no lane. Each lane takes the changed settings once it next starts, and {fare}",
                self.build
            )
        } else if !self.moves {
            format!(
                "the run is on wf build {} already, so up moves no lane and every unit in flight carries on",
                self.build
            )
        } else if self.in_flight.is_empty() {
            format!(
                "up moves the lanes onto wf build {} and no unit is in flight",
                self.build
            )
        } else {
            format!(
                "up moves the lanes onto wf build {}, and the units in flight fare so:",
                self.build
            )
        };
        if self.moves || !self.settings.is_empty() {
            text.push_str(&in_flight_lines(&self.in_flight, self.now));
        }
        if !self.settings.is_empty() {
            text.push_str(&format!(
                "\nthe run's settings that change:{}",
                setting_lines(&self.settings)
            ));
        }
        if let Some(how) = &self.how_to_settle {
            text.push_str(&format!("\nup refuses this as it was run. {how}"));
        }
        if let Some(warning) = logout_warning(&self.lingering) {
            text.push_str(&format!("\n{warning}"));
        }
        text.push_str(&sign_in_lines(&self.sign_ins));
        text
    }
}

fn in_flight_lines(units: &[Preview], now: Timestamp) -> String {
    units
        .iter()
        .map(|unit| format!("\n{}", in_flight_line(unit, now)))
        .collect()
}

fn landing_fate(unit: &Preview) -> Option<String> {
    let recalled = match unit.state {
        State::Landing => false,
        State::Recalling => true,
        _ => return None,
    };
    let costs = match (recalled, unit.session_begun) {
        (true, _) => "and parks, since it was recalled",
        (false, true) => {
            "and lands again from the start, losing the work of the session or review its landing began"
        }
        (false, false) => {
            "and lands again from the start: its landing checks run again and no session's or review's work is lost"
        }
    };
    let put_back = match unit.put_back {
        None => String::from(costs),
        Some(PutBack::Uncounted) => format!("uncounted, {costs}"),
        Some(PutBack::Counted) => format!("counted as a put-back, {costs}"),
        Some(PutBack::GetsStuck) => String::from(
            "counted as the last put-back it may have, and goes stuck instead of landing again",
        ),
    };
    match &unit.fate {
        Fate::HandedBack { step, why } => Some(format!(
            "its landing ends at step {step}, {put_back}: {why}"
        )),
        Fate::Diverges { step, why } => Some(format!(
            "its landing diverges at step {step}, {put_back}: {why}"
        )),
        Fate::CannotTell { step, step_kind } => {
            let ends = match unit.put_back {
                Some(PutBack::Counted | PutBack::GetsStuck) => "diverges there or later",
                Some(PutBack::Uncounted) | None => "ends there",
            };
            Some(format!(
                "cannot be told: its lander does {step_kind} before step {step}, which the journal holds, and a preview does not. If its landing {ends}, it ends {put_back}"
            ))
        }
        Fate::Stops { why } => Some(format!("stops when its lander replays: {why}")),
        Fate::CarriesOn { step: None, .. } => Some(String::from(
            "carries on: its lander has no step left to run",
        )),
        Fate::CarriesOn { .. } | Fate::KeepsItsSession { .. } => None,
    }
}

fn in_flight_line(unit: &Preview, now: Timestamp) -> String {
    let session = || match unit.session_since {
        Some(since) => format!(
            "its session has run {}",
            lane::age_in_words(now.duration_since(since))
        ),
        None => String::from("no session of it is running"),
    };
    let fate = landing_fate(unit).unwrap_or_else(|| match &unit.fate {
        Fate::CarriesOn {
            step: Some(step),
            step_kind: Some(kind),
            begun: true,
        } => format!("carries on with step {step} ({kind}), already begun"),
        Fate::CarriesOn {
            step: Some(step),
            step_kind,
            ..
        } => format!(
            "carries on: step {step} ({}) is next",
            step_kind.as_deref().unwrap_or("work")
        ),
        Fate::CarriesOn { step: None, .. } => {
            String::from("carries on: its program has no step left to run")
        }
        Fate::KeepsItsSession { step } => format!(
            "keeps its session at step {step} under the words it began with; its next session gets the new prompt"
        ),
        Fate::HandedBack { step, why } => format!(
            "is handed back at step {step} and starts over, uncounted; {}: {why}",
            session()
        ),
        Fate::Diverges { step, why } => format!(
            "diverges at step {step} and goes stuck; {}: {why}",
            session()
        ),
        Fate::CannotTell { step, step_kind } => format!(
            "cannot be told: its program does {step_kind} before step {step}, which the journal holds, and a preview does not, so it may be handed back"
        ),
        Fate::Stops { why } => format!("stops when its program replays: {why}"),
    });
    let owner = if unit.waits_on_owner && unit.holds_up_a_move() {
        "; it goes on only once the owner acts"
    } else {
        ""
    };
    format!(
        "  unit {} {:?} (attempt {}, {}): {fate}{owner}",
        unit.unit, unit.title, unit.attempt, unit.state
    )
}

impl Render for UpLine {
    fn human(&self) -> String {
        let mut text = format!(
            "{} run {}: {}, kept by {} on wf build {}",
            if self.new { "opened" } else { "changed" },
            self.run.id,
            describe(&self.run, &self.unit_scopes),
            self.keeper,
            self.build
        );
        if self.moves {
            text.push_str(&format!(
                "\nthe keeper starts again on wf build {} and moves the lanes and lander onto it from {}; sessions keep running",
                self.build,
                shown_build(self.run.build.as_ref().map(|run| &run.build))
            ));
        }
        if let Some(way_back) = &self.way_back {
            text.push_str(&format!("\n{}", way_back.line()));
        }
        if let Some(why) = &self.no_way_back {
            text.push_str(&format!(
                "\nwarning: this move kept nothing to go back to: {why}"
            ));
        }
        if self.no_stack_lander {
            text.push_str(&format!("\n{NO_STACK_LANDER}"));
        }
        if !self.settings.is_empty() {
            text.push_str(&format!(
                "\nthese settings of the run changed, and each lane takes them once it next starts:{}",
                setting_lines(&self.settings)
            ));
        }
        text.push_str(&in_flight_lines(&self.in_flight, self.now));
        if let Some(warning) = logout_warning(&self.lingering) {
            text.push_str(&format!("\n{warning}"));
        }
        text.push_str(&sign_in_lines(&self.sign_ins));
        text
    }
}

fn shown_build(build: Option<&os::Build>) -> String {
    build.map_or_else(
        || String::from("a wf build from before runs named theirs"),
        |build| format!("wf build {build}"),
    )
}

pub(crate) fn describe(run: &Run, unit_scopes: &[String]) -> String {
    let lanes = match run.lanes {
        1 => String::from("1 lane"),
        n => format!("{n} lanes"),
    };
    let lanes = match kinds_in_words(run) {
        Some(kinds) => format!("{lanes} ({kinds})"),
        None => lanes,
    };
    let until = match run.until {
        Some(until) => format!("until {}", local_time(until)),
        None => String::from("until down"),
    };
    let only = if run.only.is_empty() {
        String::new()
    } else {
        format!(", only {}", run.only.join(", "))
    };
    let landers = if unit_scopes.is_empty() {
        String::from(" and a lander")
    } else {
        format!(
            ", the shared lander and the lander of each scope with something to land ({})",
            unit_scopes.join(", ")
        )
    };
    let stack_lander = if run.stack_lander {
        ", keeping the stack lander"
    } else {
        ""
    };
    format!(
        "{lanes}{landers} {until} (grace {:#}){only}{stack_lander}",
        run.grace
    )
}

fn kinds_in_words(run: &Run) -> Option<String> {
    if run.kinds.is_empty() {
        return None;
    }
    let mut counted: Vec<(&str, u32)> = Vec::new();
    for seat in 1..=run.lanes {
        let kind = run.kind_of(seat).unwrap_or("the first kind");
        match counted.last_mut() {
            Some((last, count)) if *last == kind => *count += 1,
            _ => counted.push((kind, 1)),
        }
    }
    Some(
        counted
            .iter()
            .map(|(kind, count)| format!("{count} {kind}"))
            .collect::<Vec<_>>()
            .join(", "),
    )
}

pub fn installed_name(installed: Installed) -> &'static str {
    match installed {
        Installed::New => "new",
        Installed::Unchanged => "unchanged",
        Installed::Changed => "changed",
    }
}

pub fn logout_warning(lingering: &Lingering) -> Option<String> {
    match lingering {
        Lingering::On => None,
        Lingering::Off => Some(String::from(
            "warning: lingering is off for this user, so the run ends at your last logout, and after a logout or a reboot nothing starts until you log in again: loginctl enable-linger turns it on",
        )),
        Lingering::Unknown { why } => Some(format!(
            "warning: whether the run outlives your last logout is unknown, since wf cannot read whether lingering is on ({why}): if it is off, loginctl enable-linger turns it on"
        )),
    }
}

pub fn no_manager(os: &dyn Os) -> Option<String> {
    let os::Unreachable { why } = os.manager_answers().err()?;
    Some(format!(
        "up started nothing: the user service manager that would keep the run did not answer ({why}). A shell from su or cron has none: log in as this user through ssh or a console and run up there, or run loginctl enable-linger for this user and set XDG_RUNTIME_DIR=/run/user/$(id -u)"
    ))
}

#[derive(Debug, Serialize)]
pub struct DownLine {
    pub run: Run,
    pub now: bool,
}

impl Render for DownLine {
    fn human(&self) -> String {
        if self.now {
            format!(
                "run {}: stopping now; sessions still running are stopped without counting their attempt",
                self.run.id
            )
        } else {
            format!(
                "run {}: lanes stop claiming; sessions still running and units still waiting get {:#} to finish",
                self.run.id, self.run.grace
            )
        }
    }
}

pub fn keeper_exit(kept: &Kept) -> u8 {
    match kept {
        Kept::Closed(_) | Kept::AnotherBuildInstalled { .. } => os::LOOK_AGAIN_EXIT,
        Kept::NoRun | Kept::Keeping(_) => 0,
    }
}

pub fn keeper_cannot_open(error: anyhow::Error) -> anyhow::Result<u8> {
    match error.downcast_ref::<store::Error>() {
        Some(store::Error::SchemaTooNew {
            found, supported, ..
        }) => {
            tracing::error!(
                name: "keeper.outgrown",
                found,
                supported,
                exit = os::WAIT_FOR_OWNER_EXIT,
                "keeper.outgrown: the state database is at schema version {found}, newer than this wf build understands ({supported}), so this keeper ends and is not started again; up from the newer wf build moves the run onto it"
            );
            Ok(os::WAIT_FOR_OWNER_EXIT)
        }
        _ => Err(error),
    }
}

pub fn keep(
    keeper: &mut Keeper<'_>,
    store: &mut Store,
    on_down: &mut dyn FnMut(&mut Store) -> Result<(), String>,
    mut tidy: impl FnMut(&Store) -> anyhow::Result<bool>,
) -> anyhow::Result<Kept> {
    let mut more = true;
    loop {
        let kept = keeper.keep(&mut || on_down(store));
        if more && kept.is_ok() {
            more = tidy(store).unwrap_or_else(|error| {
                tracing::warn!(name: "keeper.tidy_failed", why = %error, "keeper.tidy_failed");
                false
            });
        }
        match kept {
            Ok(Kept::Keeping(_)) => {}
            Ok(ended) => return Ok(ended),
            Err(error) => {
                tracing::warn!(name: "keeper.failed", why = %error, "keeper.failed");
            }
        }
        keeper.clock().sleep(KEEP_EVERY);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use os::{Call, Installed, Scripted};
    use tracker::{RunId, Runs, Up};

    use lane::{Fate, Preview, PutBack};
    use machines::unit::State;

    use super::{
        InFlight, KeeperService, KeeperStarted, Kept, WaitedForQuiet, hand_back_refused,
        keeper_cannot_open, keeper_exit, keeper_name, start_keeper,
    };
    use crate::output::Render;

    fn restarts(os: &Scripted) -> Vec<bool> {
        os.calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::StartService { restart, .. } => Some(restart),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn up_from_another_build_than_the_runs_restarts_the_keeper_and_from_the_runs_build_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            store::Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
        let at = jiff::Timestamp::from_second(1_800_000_000).unwrap();
        let (first, next) = (os::Build::of(b"first"), os::Build::of(b"next"));
        let run = Runs::new(&mut store)
            .up(
                &Up {
                    lanes: Some(1),
                    ..Up::default()
                },
                at,
            )
            .unwrap()
            .run;
        let os = Scripted::new();
        let service = KeeperService {
            factory: "toy",
            exe: "/bin/toy",
            state_dir: Path::new("/state"),
            root: Path::new("/repo"),
            env: Default::default(),
        }
        .service(keeper_name(&store).unwrap());
        assert_eq!(
            start_keeper(&os, &service, &run, &first).unwrap(),
            KeeperStarted {
                installed: Installed::New,
                restarted: true
            },
            "a run no keeper has named a wf build for is moved by the keeper up starts"
        );
        let run = Runs::new(&mut store)
            .move_to_build(&run, &first, || at)
            .unwrap();
        assert_eq!(
            start_keeper(&os, &service, &run, &first).unwrap(),
            KeeperStarted {
                installed: Installed::Unchanged,
                restarted: false
            },
            "up from the run's wf build restarts nothing"
        );
        assert_eq!(
            start_keeper(&os, &service, &run, &next).unwrap(),
            KeeperStarted {
                installed: Installed::Unchanged,
                restarted: true
            },
            "up from another wf build restarts the keeper though its unit is unchanged"
        );
        assert_eq!(restarts(&os), [true, false, true]);
    }

    fn in_flight(fate: Fate) -> Preview {
        Preview {
            unit: tracker::UnitId(3),
            title: String::from("fix the greeting"),
            kind: String::from("unit"),
            state: machines::unit::State::Claimed,
            attempt: 2,
            holder: Some(String::from("lane-1")),
            session_since: Some(jiff::Timestamp::from_second(1_800_000_000).unwrap()),
            session_begun: true,
            waits_on_owner: false,
            put_back: None,
            fate,
        }
    }

    #[test]
    fn up_names_each_unit_in_flight_and_for_one_handed_back_how_long_its_session_ran() {
        let now = jiff::Timestamp::from_second(1_800_000_000 + 57 * 60).unwrap();
        let line = InFlight {
            run: None,
            settings: Vec::new(),
            grants: Vec::new(),
            units: vec![
                in_flight(Fate::CarriesOn {
                    step: Some(4),
                    step_kind: Some(String::from("session")),
                    begun: true,
                }),
                in_flight(Fate::KeepsItsSession { step: 1 }),
                in_flight(Fate::HandedBack {
                    step: 3,
                    why: String::from("the check's command changed"),
                }),
            ],
        }
        .line(os::Build::of(b"next"), os::Lingering::On, Vec::new(), now);
        assert_eq!(line.hands_back, 1);
        let text = line.human();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[1..],
            [
                r#"  unit 3 "fix the greeting" (attempt 2, claimed): carries on with step 4 (session), already begun"#,
                r#"  unit 3 "fix the greeting" (attempt 2, claimed): keeps its session at step 1 under the words it began with; its next session gets the new prompt"#,
                r#"  unit 3 "fix the greeting" (attempt 2, claimed): is handed back at step 3 and starts over, uncounted; its session has run 57 minutes: the check's command changed"#,
            ],
            "{text}"
        );
        assert!(
            hand_back_refused(1, WaitedForQuiet::No).contains("--hand-back"),
            "{}",
            hand_back_refused(1, WaitedForQuiet::No)
        );
    }

    #[test]
    fn up_says_what_a_landing_put_back_costs_and_is_held_up_only_by_one_that_loses_work_or_gets_stuck()
     {
        let landing = |state, session_begun, put_back, fate| Preview {
            state,
            session_begun,
            put_back,
            session_since: None,
            holder: None,
            ..in_flight(fate)
        };
        let back = || Fate::HandedBack {
            step: 7,
            why: String::from("the check's command changed"),
        };
        let diverges = || Fate::Diverges {
            step: 7,
            why: String::from("the check's command changed"),
        };
        let cannot_tell = || Fate::CannotTell {
            step: 7,
            step_kind: String::from("cache"),
        };
        let uncounted = Some(PutBack::Uncounted);
        let counted = Some(PutBack::Counted);
        let gets_stuck = Some(PutBack::GetsStuck);
        let flight = InFlight {
            run: None,
            settings: Vec::new(),
            grants: Vec::new(),
            units: vec![
                landing(State::Landing, false, uncounted, back()),
                landing(State::Recalling, true, None, back()),
                landing(
                    State::Landing,
                    false,
                    None,
                    Fate::CarriesOn {
                        step: Some(8),
                        step_kind: Some(String::from("check")),
                        begun: true,
                    },
                ),
                landing(State::Landing, true, uncounted, back()),
                landing(State::Landing, false, counted, diverges()),
                landing(State::Landing, true, counted, diverges()),
                landing(State::Landing, false, gets_stuck, diverges()),
                landing(State::Landing, false, uncounted, cannot_tell()),
                landing(State::Landing, false, counted, cannot_tell()),
                landing(State::Landing, false, gets_stuck, cannot_tell()),
                landing(State::Recalling, true, None, cannot_tell()),
            ],
        };
        assert_eq!(
            (flight.hands_back(), flight.diverges(), flight.holds_up()),
            (1, 2, 4)
        );
        let text = flight
            .line(
                os::Build::of(b"next"),
                os::Lingering::On,
                Vec::new(),
                jiff::Timestamp::UNIX_EPOCH,
            )
            .human();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[1..],
            [
                r#"  unit 3 "fix the greeting" (attempt 2, landing): its landing ends at step 7, uncounted, and lands again from the start: its landing checks run again and no session's or review's work is lost: the check's command changed"#,
                r#"  unit 3 "fix the greeting" (attempt 2, recalling): its landing ends at step 7, and parks, since it was recalled: the check's command changed"#,
                r#"  unit 3 "fix the greeting" (attempt 2, landing): carries on with step 8 (check), already begun"#,
                r#"  unit 3 "fix the greeting" (attempt 2, landing): its landing ends at step 7, uncounted, and lands again from the start, losing the work of the session or review its landing began: the check's command changed"#,
                r#"  unit 3 "fix the greeting" (attempt 2, landing): its landing diverges at step 7, counted as a put-back, and lands again from the start: its landing checks run again and no session's or review's work is lost: the check's command changed"#,
                r#"  unit 3 "fix the greeting" (attempt 2, landing): its landing diverges at step 7, counted as a put-back, and lands again from the start, losing the work of the session or review its landing began: the check's command changed"#,
                r#"  unit 3 "fix the greeting" (attempt 2, landing): its landing diverges at step 7, counted as the last put-back it may have, and goes stuck instead of landing again: the check's command changed"#,
                r#"  unit 3 "fix the greeting" (attempt 2, landing): cannot be told: its lander does cache before step 7, which the journal holds, and a preview does not. If its landing ends there, it ends uncounted, and lands again from the start: its landing checks run again and no session's or review's work is lost"#,
                r#"  unit 3 "fix the greeting" (attempt 2, landing): cannot be told: its lander does cache before step 7, which the journal holds, and a preview does not. If its landing diverges there or later, it ends counted as a put-back, and lands again from the start: its landing checks run again and no session's or review's work is lost"#,
                r#"  unit 3 "fix the greeting" (attempt 2, landing): cannot be told: its lander does cache before step 7, which the journal holds, and a preview does not. If its landing diverges there or later, it ends counted as the last put-back it may have, and goes stuck instead of landing again"#,
                r#"  unit 3 "fix the greeting" (attempt 2, recalling): cannot be told: its lander does cache before step 7, which the journal holds, and a preview does not. If its landing ends there, it ends and parks, since it was recalled"#,
            ],
            "{text}"
        );
    }

    #[test]
    fn a_unit_in_the_way_that_only_the_owner_moves_is_named_as_such() {
        let unit = Preview {
            waits_on_owner: true,
            ..in_flight(Fate::HandedBack {
                step: 3,
                why: String::from("the check changed"),
            })
        };
        let line = super::in_flight_line(&unit, jiff::Timestamp::UNIX_EPOCH);
        assert!(
            line.ends_with("; it goes on only once the owner acts"),
            "{line}"
        );
        assert!(super::in_the_way(&unit).contains("only once the owner acts"));
    }

    #[test]
    fn a_required_command_counts_only_as_an_executable_file_on_the_path_given() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty");
        let plain = dir.path().join("plain");
        let runnable = dir.path().join("runnable");
        for made in [&empty, &plain, &runnable] {
            std::fs::create_dir_all(made).unwrap();
        }
        std::fs::create_dir_all(plain.join("worker-dir")).unwrap();
        os::write_program_with_mode(plain.join("fake-worker"), "#!/bin/sh\n", 0o644).unwrap();
        os::write_program(runnable.join("fake-worker"), "#!/bin/sh\n").unwrap();
        let path = |dirs: &[&Path]| {
            dirs.iter()
                .map(|dir| dir.display().to_string())
                .collect::<Vec<_>>()
                .join(":")
        };

        let missing = super::unrunnable_requirement("fake-worker", Some(&path(&[&empty])));
        let missing = missing.expect("nothing on the path runs fake-worker");
        assert!(
            missing.contains("fake-worker") && missing.contains(".env(\"PATH\""),
            "{missing}"
        );
        assert!(super::unrunnable_requirement("fake-worker", None).is_some());
        assert!(super::unrunnable_requirement("worker-dir", Some(&path(&[&plain]))).is_some());

        let unexecutable = super::unrunnable_requirement("fake-worker", Some(&path(&[&plain])))
            .expect("a file without execute permission does not run");
        assert!(
            unexecutable.contains(&format!("chmod +x {}", plain.join("fake-worker").display())),
            "{unexecutable}"
        );

        assert_eq!(
            super::unrunnable_requirement("fake-worker", Some(&path(&[&plain, &runnable]))),
            None
        );
        assert_eq!(
            super::unrunnable_requirement(
                &runnable.join("fake-worker").to_string_lossy(),
                Some("")
            ),
            None
        );
        assert!(
            super::unrunnable_requirement(&plain.join("fake-worker").to_string_lossy(), None)
                .is_some()
        );
    }

    #[test]
    fn a_keeper_that_cannot_open_a_store_a_newer_wf_build_migrated_ends_with_a_status_its_unit_does_not_restart()
     {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let store = store::Store::open(&path, uuid::Uuid::from_u128(1)).unwrap();
        store
            .sql()
            .unwrap()
            .pragma_update(None, "user_version", store::SCHEMA_VERSION + 1)
            .unwrap();
        drop(store);
        let Err(too_new) = store::Store::open(&path, uuid::Uuid::from_u128(1)) else {
            panic!("a store at a newer schema opened");
        };
        assert_eq!(
            keeper_cannot_open(too_new.into()).unwrap(),
            os::WAIT_FOR_OWNER_EXIT
        );
        let unit = os::systemd_unit_text(&os::Service {
            name: os::JobName::new("wf-keeper-1").unwrap(),
            description: String::from("keeper"),
            command: vec![String::from("/bin/toy")],
            dir: std::path::PathBuf::from("/repo"),
            env: Default::default(),
            output: std::path::PathBuf::from("/out"),
        });
        assert!(
            unit.contains(&format!(
                "RestartPreventExitStatus={}\n",
                os::WAIT_FOR_OWNER_EXIT
            )),
            "{unit}"
        );
        assert!(
            keeper_cannot_open(anyhow::anyhow!("the disk is gone")).is_err(),
            "any other failure is the keeper's ordinary failure, restarted after a pause"
        );
    }

    #[test]
    fn a_keeper_that_finds_another_build_installed_ends_with_75_so_its_unit_starts_it_again() {
        let installed = Kept::AnotherBuildInstalled {
            run: RunId(1),
            file: std::path::PathBuf::from("/bin/toy"),
            installed: os::Build::of(b"next"),
        };
        assert_eq!(keeper_exit(&installed), os::LOOK_AGAIN_EXIT);
        assert_eq!(keeper_exit(&Kept::Closed(RunId(1))), os::LOOK_AGAIN_EXIT);
        assert_eq!(keeper_exit(&Kept::NoRun), 0);
    }
}

#[derive(serde::Serialize)]
pub struct Resized(pub Run);
impl Render for Resized {
    fn human(&self) -> String {
        format!("run {} now requests {} lanes", self.0.id, self.0.lanes)
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct Granted(pub tracker::Grant);

impl Render for Granted {
    fn human(&self) -> String {
        let tracker::Grant { run, action, .. } = &self.0;
        format!(
            "granted {action} in run {run}: whoever acts for the owner with --by may {} until the run ends",
            action.allows()
        )
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct GrantTable(pub Vec<tracker::Grant>);

impl Render for GrantTable {
    fn human(&self) -> String {
        if self.0.is_empty() {
            return String::from("no run holds a grant");
        }
        let mut rows = vec![["RUN", "ACTION", "GRANTED", "WHY"].map(String::from)];
        rows.extend(self.0.iter().map(|grant| {
            [
                grant.run.to_string(),
                grant.action.to_string(),
                grant.at.to_string(),
                grant.note.replace('\n', " ⏎ "),
            ]
        }));
        crate::commands::table(&rows)
    }
}
