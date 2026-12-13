use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use jiff::civil::{DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use lane::{Keeper, Kept, Member};
use machines::unit::State;
use os::{Installed, JobName, Lingering, Os, Service};
use serde::Serialize;
use store::Store;
use strum::IntoEnumIterator;
use tracker::{Run, Runs, Tracker};

use crate::output::Render;

pub const KEEPER_OUTPUT: &str = "keeper.out";
pub const KEEP_EVERY: SignedDuration = SignedDuration::from_secs(2);
pub const SERVICE_DIR_ENV: &str = "WF_SERVICE_DIR";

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

pub fn keeper_name(store: &Store) -> Result<JobName, os::BadName> {
    let prefix = jobs::name_prefix(&store.id().to_string());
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

pub fn systemd() -> os::Systemd {
    match std::env::var_os(SERVICE_DIR_ENV) {
        Some(dir) => os::Systemd::new().with_runtime_systemd_unit_dir(PathBuf::from(dir)),
        None => os::Systemd::new(),
    }
}

#[derive(Debug, Serialize)]
pub struct UpLine {
    pub run: Run,
    pub new: bool,
    pub keeper: String,
    pub installed: &'static str,
    pub lingering: Option<bool>,
}

impl Render for UpLine {
    fn human(&self) -> String {
        let mut text = format!(
            "{} run {}: {}, kept by {}",
            if self.new { "opened" } else { "changed" },
            self.run.id,
            describe(&self.run),
            self.keeper
        );
        if self.lingering == Some(false) {
            text.push_str("\nwarning: lingering is off for this user, so after a reboot nothing starts until you log in: loginctl enable-linger turns it on");
        }
        text
    }
}

fn describe(run: &Run) -> String {
    let lanes = match run.lanes {
        1 => String::from("1 lane"),
        n => format!("{n} lanes"),
    };
    let lanes = match kinds_in_words(run) {
        Some(kinds) => format!("{lanes} ({kinds})"),
        None => lanes,
    };
    let until = match run.until {
        Some(until) => format!(
            "until {}",
            until
                .to_zoned_datetime(TimeZone::system())
                .strftime("%Y-%m-%d %H:%M %Z")
        ),
        None => String::from("until down"),
    };
    let only = if run.only.is_empty() {
        String::new()
    } else {
        format!(", only {}", run.only.join(", "))
    };
    format!("{lanes} and a lander {until} (grace {:#}){only}", run.grace)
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

pub fn lingering(os: &dyn Os) -> Option<bool> {
    match os.lingering() {
        Lingering::On => Some(true),
        Lingering::Off => Some(false),
        Lingering::Unknown { why } => {
            tracing::warn!(name: "up.lingering_unknown", why, "up.lingering_unknown");
            None
        }
    }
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
                "run {}: lanes stop claiming; sessions still running get {:#} to finish",
                self.run.id, self.run.grace
            )
        }
    }
}

#[derive(Debug, Serialize)]
pub struct LaneLine {
    pub lane: String,
    pub running: bool,
    pub job: Option<String>,
    pub unit: Option<i64>,
    pub attempt: Option<u32>,
    pub step: Option<String>,
    pub since: Option<Timestamp>,
    pub left_down: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct OwnersLine {
    pub session: String,
    pub unit: i64,
    pub title: String,
    pub attempt: u32,
    pub step: Option<String>,
    pub since: Option<Timestamp>,
    pub held_until: Option<Timestamp>,
}

#[derive(Debug, Serialize)]
pub struct Status {
    pub run: Option<Run>,
    pub lanes: Vec<LaneLine>,
    pub lander: Option<LaneLine>,
    pub owners: Vec<OwnersLine>,
    pub counts: BTreeMap<String, u32>,
}

fn clock_time(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%H:%M:%S")
        .to_string()
}

impl Render for Status {
    fn human(&self) -> String {
        let mut text = match &self.run {
            Some(run) => format!("run {}: {}\n", run.id, describe(run)),
            None => String::from("no run is open\n"),
        };
        for line in self.lanes.iter().chain(&self.lander) {
            let state = if line.running { "running" } else { "down" };
            text.push_str(&format!("  {}: {state}", line.lane));
            if let (Some(unit), Some(attempt)) = (line.unit, line.attempt) {
                text.push_str(&format!(", unit {unit} at attempt {attempt}"));
            }
            if let Some(step) = &line.step {
                text.push_str(&format!(", {step}"));
            }
            if let Some(since) = line.since {
                text.push_str(&format!(" since {}", clock_time(since)));
            }
            if let Some(why) = &line.left_down {
                text.push_str(&format!(", left down: {why}"));
            }
            text.push('\n');
        }
        for line in &self.owners {
            text.push_str(&format!(
                "  the owner's session {}: unit {} ({}) at attempt {}",
                line.session, line.unit, line.title, line.attempt
            ));
            if let Some(step) = &line.step {
                text.push_str(&format!(", {step}"));
            }
            if let Some(since) = line.since {
                text.push_str(&format!(" since {}", clock_time(since)));
            }
            if let Some(until) = line.held_until {
                text.push_str(&format!(
                    ", held until {}",
                    until
                        .to_zoned_datetime(TimeZone::system())
                        .strftime("%Y-%m-%d %H:%M")
                ));
            }
            text.push('\n');
        }
        let counts: Vec<String> = self
            .counts
            .iter()
            .filter(|(_, count)| **count > 0)
            .map(|(state, count)| format!("{count} {state}"))
            .collect();
        text.push_str(&format!(
            "units: {}\n",
            if counts.is_empty() {
                String::from("none")
            } else {
                counts.join(", ")
            }
        ));
        text
    }
}

pub fn status(store: &mut Store, os: &dyn Os, now: Timestamp) -> anyhow::Result<Status> {
    let run = Runs::new(store).open_run()?;
    let mut counts: BTreeMap<String, u32> =
        State::iter().map(|state| (state.to_string(), 0)).collect();
    for unit in Tracker::new(store).list(None)? {
        *counts.entry(unit.state.to_string()).or_default() += 1;
    }
    let mut owners = Vec::new();
    for unit in Tracker::new(store).list(Some(State::Claimed))? {
        let Some(holder) = unit
            .holder
            .clone()
            .filter(|holder| lane::held_by_a_session(holder))
        else {
            continue;
        };
        let step = current_step(store, unit.id.0, unit.attempt)?;
        owners.push(OwnersLine {
            session: holder,
            unit: unit.id.0,
            title: unit.title.clone(),
            attempt: unit.attempt,
            since: step.as_ref().map(|(_, since)| *since),
            step: step.map(|(kind, _)| kind),
            held_until: unit.lease_until,
        });
    }
    let Some(run) = run else {
        return Ok(Status {
            run: None,
            lanes: Vec::new(),
            lander: None,
            owners,
            counts,
        });
    };
    let mut jobs = jobs::Jobs::new(store, os);
    let prefix = lane::MemberTag::of_run(run.id);
    let mut latest: BTreeMap<Member, jobs::Job> = BTreeMap::new();
    for job in jobs.list(None)? {
        if let Some(tag) = job.tag.as_deref().and_then(lane::MemberTag::parse)
            && job
                .tag
                .as_deref()
                .is_some_and(|tag| tag.starts_with(&prefix))
        {
            let job = if job.state.is_final() {
                job
            } else {
                jobs.observe(job.id, now)?
            };
            latest.insert(tag.member, job);
        }
    }
    let claimed = Tracker::new(store).list(Some(State::Claimed))?;
    let mut members: Vec<Member> = (1..=run.lanes).map(Member::Lane).collect();
    members.extend(
        latest
            .keys()
            .copied()
            .filter(|member| *member != Member::Lander),
    );
    members.sort_unstable();
    members.dedup();
    let line = |member: Member| -> anyhow::Result<LaneLine> {
        let job = latest.get(&member);
        let holder = member.to_string();
        let held = claimed
            .iter()
            .find(|unit| unit.holder.as_deref() == Some(holder.as_str()));
        let step = match held {
            Some(unit) => current_step(store, unit.id.0, unit.attempt)?,
            None => None,
        };
        Ok(LaneLine {
            lane: holder,
            running: job.is_some_and(|job| !job.state.is_final()),
            job: job.map(|job| job.name.to_string()),
            unit: held.map(|unit| unit.id.0),
            attempt: held.map(|unit| unit.attempt),
            since: step.as_ref().map(|(_, since)| *since),
            step: step.map(|(kind, _)| kind),
            left_down: run
                .left_down
                .get(&member.seat())
                .map(|down| down.why.clone()),
        })
    };
    let lanes = members
        .into_iter()
        .map(line)
        .collect::<anyhow::Result<Vec<_>>>()?;
    let lander = Some(line(Member::Lander)?);
    Ok(Status {
        run: Some(run),
        lanes,
        lander,
        owners,
        counts,
    })
}

use machines::Machine;

fn current_step(
    store: &Store,
    unit: i64,
    attempt: u32,
) -> anyhow::Result<Option<(String, Timestamp)>> {
    let found: Option<(String, i64)> = store
        .sql()
        .prepare(
            "SELECT kind, started_at FROM effect WHERE unit = ?1 AND attempt = ?2 ORDER BY seq DESC LIMIT 1",
        )?
        .query_map([unit, i64::from(attempt)], |row| Ok((row.get(0)?, row.get(1)?)))?
        .next()
        .transpose()?;
    Ok(match found {
        Some((kind, at)) => Some((kind, Timestamp::from_millisecond(at)?)),
        None => None,
    })
}

pub fn keep(
    keeper: &mut Keeper<'_>,
    on_down: &mut dyn FnMut() -> Result<(), String>,
) -> anyhow::Result<Kept> {
    loop {
        match keeper.keep(on_down) {
            Ok(Kept::Keeping(_)) => {}
            Ok(ended) => return Ok(ended),
            Err(error) => {
                tracing::warn!(name: "keeper.failed", why = %error, "keeper.failed");
            }
        }
        keeper.clock().sleep(KEEP_EVERY);
    }
}
