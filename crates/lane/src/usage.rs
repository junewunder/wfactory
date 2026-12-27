use std::fmt::{self, Display};
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use machines::provider::{Event, State};
use machines::{Illegal, Machine, step};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use store::Store;
use strum::{EnumIter, IntoEnumIterator};
use tracker::{
    Cause, HeldByLevel, LEFT_UNDER_LEVEL, PROGRAM_MISSING_ENDED, SIGN_IN_REFUSED, STILL_REFUSED,
    Setting, SettingPlace, SettingValue, Unit,
};

use crate::Error;
use crate::plan_try::PlanTry;

pub const USAGE_FILE: &str = "wf/usage.json";
pub const USAGE_FILE_ENV: &str = "WF_USAGE_FILE";
pub const DEFAULT_PAUSE_BELOW: u32 = 8;
const FACTORYS_LEVEL: &str = "the factory's default";
pub const USAGE_RECHECK: SignedDuration = SignedDuration::from_mins(1);
pub const LIMIT_WAIT: SignedDuration = SignedDuration::from_mins(30);
pub const READING_AHEAD: SignedDuration = SignedDuration::from_mins(5);
pub const FIRST_OUTAGE_WAIT: SignedDuration = SignedDuration::from_mins(1);
pub const LONGEST_OUTAGE_WAIT: SignedDuration = SignedDuration::from_mins(30);
pub use tracker::USAGE_LIMIT_ENDED;
pub const PROVIDER_OUTAGE_ENDED: &str = "the provider could not serve its session";
pub const SIGN_IN_REFUSED_ENDED: &str = "the provider refused the sign-in of its session";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unserved {
    Limit(String),
    Outage(String),
    ProgramMissing(String),
    SignIn(String),
}

impl Unserved {
    fn parts(&self) -> (&'static str, &str) {
        match self {
            Unserved::Limit(words) => (USAGE_LIMIT_ENDED, words),
            Unserved::Outage(words) => (PROVIDER_OUTAGE_ENDED, words),
            Unserved::ProgramMissing(program) => (PROGRAM_MISSING_ENDED, program),
            Unserved::SignIn(words) => (SIGN_IN_REFUSED_ENDED, words),
        }
    }

    pub(crate) fn of_a_try(self) -> Unserved {
        match self {
            Unserved::Limit(words) => Unserved::Limit(format!("{STILL_REFUSED}: {words}")),
            other => other,
        }
    }

    pub fn cause(&self) -> Cause {
        match self {
            Unserved::Limit(_) => Cause::ProviderLimit,
            Unserved::Outage(_) | Unserved::ProgramMissing(_) => Cause::ProviderUnreachable,
            Unserved::SignIn(_) => Cause::ProviderSignIn,
        }
    }

    pub fn while_it_landed(&self) -> String {
        let (ended, words) = self.parts();
        format!("{ended} while it landed, so nothing is counted: {words}")
    }

    pub(crate) fn read_back(why: &str) -> Option<Unserved> {
        let words = |ended: &str| {
            why.strip_prefix(ended)
                .map(|words| words.trim_start_matches(": ").to_owned())
        };
        words(USAGE_LIMIT_ENDED)
            .map(Unserved::Limit)
            .or_else(|| words(PROVIDER_OUTAGE_ENDED).map(Unserved::Outage))
            .or_else(|| words(PROGRAM_MISSING_ENDED).map(Unserved::ProgramMissing))
            .or_else(|| words(SIGN_IN_REFUSED_ENDED).map(Unserved::SignIn))
    }
}

impl Display for Unserved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (ended, words) = self.parts();
        write!(f, "{ended}: {words}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowName {
    FiveHour,
    SevenDay,
}

impl WindowName {
    pub fn of(stream_name: &str) -> Option<WindowName> {
        match stream_name {
            "five_hour" => Some(WindowName::FiveHour),
            "seven_day" => Some(WindowName::SevenDay),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            WindowName::FiveHour => "five_hour",
            WindowName::SevenDay => "seven_day",
        }
    }

    pub fn lasting(minutes: u64) -> Option<WindowName> {
        match minutes {
            300 => Some(WindowName::FiveHour),
            10_080 => Some(WindowName::SevenDay),
            _ => None,
        }
    }
}

impl Display for WindowName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            WindowName::FiveHour => "5-hour window",
            WindowName::SevenDay => "week",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub used_percent: u32,
    pub resets_at: Timestamp,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RateLimits {
    pub five_hour: Option<Window>,
    pub seven_day: Option<Window>,
}

impl RateLimits {
    pub fn is_empty(&self) -> bool {
        self.five_hour.is_none() && self.seven_day.is_none()
    }

    pub fn set(&mut self, name: WindowName, window: Window) {
        match name {
            WindowName::FiveHour => self.five_hour = Some(window),
            WindowName::SevenDay => self.seven_day = Some(window),
        }
    }

    pub fn update(&mut self, newer: RateLimits) {
        self.five_hour = newer.five_hour.or(self.five_hour);
        self.seven_day = newer.seven_day.or(self.seven_day);
    }

    pub fn refused(&self) -> Option<WindowName> {
        [
            (WindowName::FiveHour, self.five_hour),
            (WindowName::SevenDay, self.seven_day),
        ]
        .into_iter()
        .find_map(|(name, window)| window.filter(|window| window.refused).map(|_| name))
    }
}

pub fn used_percent(utilization: f64) -> Option<u32> {
    if !utilization.is_finite() || utilization < 0.0 {
        return None;
    }
    let millionths = (utilization * 1_000_000.0).round();
    let percent = (millionths / 10_000.0).ceil();
    Some(percent.min(f64::from(u32::MAX)) as u32)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    #[serde(flatten)]
    pub window: Window,
    pub read_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitHit {
    pub at: Timestamp,
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub just_after_a_reset: bool,
}

impl LimitHit {
    fn whole_wait(&self) -> Timestamp {
        self.at.saturating_add(LIMIT_WAIT).unwrap_or(self.at)
    }

    fn until(&self) -> Timestamp {
        let reset = self.resets_at.filter(|_| !self.just_after_a_reset);
        reset.map_or(self.whole_wait(), |reset| reset.min(self.whole_wait()))
    }

    fn makes_a_hit_just_after_a_reset(&self, at: Timestamp) -> bool {
        let its_reset_just_passed = self
            .resets_at
            .is_some_and(|reset| reset <= at && at.duration_since(reset) < LIMIT_WAIT);
        its_reset_just_passed || (self.just_after_a_reset && at < self.whole_wait())
    }

    fn what_is_waited_for(&self) -> &'static str {
        match (self.just_after_a_reset, self.resets_at) {
            (true, _) => "just after its window was to reset",
            (false, Some(_)) => "and its window has not reset",
            (false, None) => "and no reading says when it resets",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outage {
    pub at: Timestamp,
    pub until: Timestamp,
    pub doubles_after: Timestamp,
    pub in_a_row: u32,
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<SignInRefused>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInRefused {
    pub since: Timestamp,
    pub why: String,
}

impl Display for SignInRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{SIGN_IN_REFUSED} since {} ({})", self.since, self.why)
    }
}

impl Outage {
    fn was_waited_out_at(&self, at: Timestamp) -> bool {
        at >= self.doubles_after
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionRan {
    pub launched_at: Timestamp,
    pub ended_at: Timestamp,
    pub was_served: bool,
}

fn outage_wait(in_a_row: u32) -> SignedDuration {
    let doublings = in_a_row.saturating_sub(1).min(16);
    FIRST_OUTAGE_WAIT
        .saturating_mul(1i32 << doublings)
        .min(LONGEST_OUTAGE_WAIT)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<Reading>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seven_day: Option<Reading>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_hit: Option<LimitHit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outage: Option<Outage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_try: Option<PlanTry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pause {
    pub until: Timestamp,
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_try: Option<Timestamp>,
}

impl Pause {
    pub(crate) fn new(until: Timestamp, why: String) -> Pause {
        Pause {
            until,
            why,
            next_try: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PauseLevel {
    pub percent: u32,
    pub from: String,
}

impl From<u32> for PauseLevel {
    fn from(percent: u32) -> PauseLevel {
        PauseLevel {
            percent,
            from: String::from(FACTORYS_LEVEL),
        }
    }
}

impl PauseLevel {
    fn set_by(setting: &Setting) -> Option<PauseLevel> {
        let SettingValue::PauseBelow { percent, provider } = &setting.value else {
            return None;
        };
        let of = provider
            .as_ref()
            .map(|provider| format!(" and {provider}"))
            .unwrap_or_default();
        Some(PauseLevel {
            percent: *percent,
            from: format!(
                "set for {}{of} by {}",
                setting.place,
                tracker::actor_in_words(&setting.by)
            ),
        })
    }
}

impl Display for PauseLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}% the lanes keep ({})", self.percent, self.from)
    }
}

#[derive(Debug, Default)]
struct Pauses {
    refused: Vec<Pause>,
    others: Vec<Pause>,
}

impl Display for Pause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} until {}", self.why, self.until)?;
        match self.next_try {
            Some(next) => write!(f, ", and one session tries the plan from {next}"),
            None => Ok(()),
        }
    }
}

impl Usage {
    fn readings(&self) -> [(WindowName, Option<&Reading>); 2] {
        [
            (WindowName::FiveHour, self.five_hour.as_ref()),
            (WindowName::SevenDay, self.seven_day.as_ref()),
        ]
    }

    fn slot(&mut self, name: WindowName) -> &mut Option<Reading> {
        match name {
            WindowName::FiveHour => &mut self.five_hour,
            WindowName::SevenDay => &mut self.seven_day,
        }
    }

    pub fn take(&mut self, limits: &RateLimits, read_at: Timestamp, now: Timestamp) -> bool {
        let mut changed = false;
        for (name, window) in [
            (WindowName::FiveHour, limits.five_hour),
            (WindowName::SevenDay, limits.seven_day),
        ] {
            let Some(window) = window else {
                continue;
            };
            let slot = self.slot(name);
            if slot.is_none_or(|kept| kept.read_at <= read_at || ahead_of(kept.read_at, now)) {
                *slot = Some(Reading { window, read_at });
                changed = true;
            }
        }
        legal(self.end_try_with_its_refusal(now)) || changed
    }

    fn take_last(&mut self, limits: &RateLimits, ran: SessionRan, now: Timestamp) -> bool {
        let unless_refused_while_it_ran = |last: Option<Window>, kept: Option<Reading>| {
            let refused =
                kept.is_some_and(|kept| kept.window.refused && kept.read_at > ran.launched_at);
            last.filter(|last| last.refused || !refused)
        };
        let last = RateLimits {
            five_hour: unless_refused_while_it_ran(limits.five_hour, self.five_hour),
            seven_day: unless_refused_while_it_ran(limits.seven_day, self.seven_day),
        };
        self.take(&last, ran.ended_at, now)
    }

    fn moved_since(&self, before: &Usage) -> Vec<(WindowName, Reading, Option<Reading>)> {
        let shown = |reading: &Reading| (reading.window.used_percent, reading.window.resets_at);
        self.readings()
            .into_iter()
            .zip(before.readings())
            .filter_map(|((name, kept), (_, replaced))| {
                let kept = kept?;
                (Some(shown(kept)) != replaced.map(shown)).then(|| (name, *kept, replaced.copied()))
            })
            .collect()
    }

    pub fn trusted(&self, now: Timestamp) -> Usage {
        let ahead = |at: Timestamp| ahead_of(at, now);
        Usage {
            five_hour: self.five_hour.filter(|reading| !ahead(reading.read_at)),
            seven_day: self.seven_day.filter(|reading| !ahead(reading.read_at)),
            limit_hit: self.limit_hit.clone().filter(|hit| !ahead(hit.at)),
            outage: self.outage.clone().filter(|outage| !ahead(outage.at)),
            plan_try: self.plan_try.clone().filter(|tried| !ahead(tried.at)),
        }
    }

    pub fn provider(&self) -> State {
        match &self.outage {
            Some(outage) if outage.sign_in.is_some() => State::SignedOut,
            Some(_) => State::Out,
            None => State::INITIAL,
        }
    }

    fn provider_moved(&mut self, event: Event, outage: Option<Outage>) -> Result<(), Illegal> {
        let from = self.provider();
        let to = step(from, event)?;
        tracing::info!(
            name: "provider.moved",
            machine = State::NAME,
            from = %from,
            event = %event,
            to = %to,
            in_a_row = outage.as_ref().map(|outage| outage.in_a_row),
            until = outage.as_ref().map(|outage| outage.until.to_string()),
            why = outage.as_ref().map(|outage| outage.why.as_str()),
            "provider.moved"
        );
        self.outage = outage.filter(|_| to != State::Serving);
        Ok(())
    }

    pub fn failed_to_serve(
        &mut self,
        why: &str,
        ran: SessionRan,
        now: Timestamp,
    ) -> Result<bool, Illegal> {
        self.not_served(Event::Failed, why, ran, now)
    }

    pub fn refused_the_sign_in(
        &mut self,
        why: &str,
        ran: SessionRan,
        now: Timestamp,
    ) -> Result<bool, Illegal> {
        self.not_served(Event::SignInRefused, why, ran, now)
    }

    fn not_served(
        &mut self,
        event: Event,
        why: &str,
        ran: SessionRan,
        now: Timestamp,
    ) -> Result<bool, Illegal> {
        if ran.was_served
            && let Some(outage) = &self.outage
            && outage.was_waited_out_at(ran.launched_at)
        {
            self.provider_moved(Event::Served, None)?;
        }
        let before = self
            .outage
            .as_ref()
            .filter(|outage| !ahead_of(outage.at, now));
        let (in_a_row, same_row_from) = match before {
            None => (1, None),
            Some(outage) if outage.was_waited_out_at(ran.launched_at) => {
                (outage.in_a_row.saturating_add(1), None)
            }
            Some(outage) if ran.ended_at >= outage.until => {
                (outage.in_a_row, Some(outage.doubles_after))
            }
            Some(_) => return Ok(false),
        };
        let at = ran.ended_at;
        let until = at.saturating_add(outage_wait(in_a_row)).unwrap_or(at);
        let stood = self.outage.as_ref().and_then(|last| last.sign_in.clone());
        let sign_in = match event {
            Event::SignInRefused => Some(SignInRefused {
                since: stood.map_or(at, |stood| stood.since.min(at)),
                why: why.to_owned(),
            }),
            Event::Failed | Event::Served => stood,
        };
        let outage = Outage {
            at,
            until,
            doubles_after: same_row_from.unwrap_or(until),
            in_a_row,
            why: why.to_owned(),
            sign_in,
        };
        self.provider_moved(event, Some(outage))?;
        Ok(true)
    }

    pub fn served(&mut self, since: Timestamp, now: Timestamp) -> Result<bool, Illegal> {
        let waited_out = self.outage.as_ref().is_some_and(|outage| {
            ahead_of(outage.at, now) || (outage.was_waited_out_at(since) && since >= outage.at)
        });
        if waited_out {
            self.provider_moved(Event::Served, None)?;
        }
        Ok(waited_out)
    }

    pub fn used(&self, name: WindowName, now: Timestamp) -> Option<u32> {
        let reading = match name {
            WindowName::FiveHour => self.five_hour,
            WindowName::SevenDay => self.seven_day,
        }?;
        Some(match reading.window.resets_at <= now {
            true => 0,
            false => reading.window.used_percent,
        })
    }

    fn used_up_window_resets_at(&self, hit_at: Timestamp) -> Option<Timestamp> {
        self.readings()
            .into_iter()
            .filter_map(|(_, reading)| reading.map(|reading| reading.window))
            .filter(|window| window.refused || window.used_percent >= 100)
            .map(|window| window.resets_at)
            .filter(|resets_at| *resets_at > hit_at)
            .max()
    }

    fn hit_the_limit(&mut self, why: &str, at: Timestamp, now: Timestamp) -> bool {
        let trusted = self.trusted(now);
        let last = trusted.limit_hit.as_ref();
        if last.is_some_and(|last| last.at >= at) {
            return false;
        }
        self.limit_hit = Some(LimitHit {
            at,
            why: why.to_owned(),
            resets_at: trusted.used_up_window_resets_at(at),
            just_after_a_reset: last.is_some_and(|last| last.makes_a_hit_just_after_a_reset(at)),
        });
        true
    }

    pub fn pause(&self, now: Timestamp, level: impl Into<PauseLevel>) -> Option<Pause> {
        let usage = self.trusted(now);
        let Pauses { refused, others } = usage.pauses(now, &level.into());
        let held_until = others.iter().map(|pause| pause.until).max();
        let longest = refused
            .into_iter()
            .chain(others)
            .max_by_key(|pause| pause.until)?;
        Some(Pause {
            next_try: usage.next_try(now, held_until),
            ..longest
        })
    }

    pub(crate) fn only_refused(&self, now: Timestamp, level: &PauseLevel) -> bool {
        let Pauses { refused, others } = self.pauses(now, level);
        !refused.is_empty() && others.is_empty()
    }

    fn under_level(&self, now: Timestamp, level: &PauseLevel) -> Option<(Window, Pause)> {
        let window = self.five_hour?.window;
        let left = 100u32.saturating_sub(window.used_percent);
        (window.resets_at > now && left < level.percent).then(|| {
            let why = format!("{left}{LEFT_UNDER_LEVEL}{level}");
            (window, Pause::new(window.resets_at, why))
        })
    }

    fn pauses(&self, now: Timestamp, level: &PauseLevel) -> Pauses {
        let mut pauses = Pauses::default();
        for (name, reading) in self.readings() {
            let Some(reading) = reading.filter(|reading| reading.window.resets_at > now) else {
                continue;
            };
            if reading.window.refused {
                pauses.refused.push(Pause::new(
                    reading.window.resets_at,
                    format!("the plan refused sessions for the {name}"),
                ));
            }
        }
        if let Some((window, pause)) = self.under_level(now, level) {
            match window.refused {
                true => pauses.refused.push(pause),
                false => pauses.others.push(pause),
            }
        }
        if let Some(hit) = &self.limit_hit {
            let read_since = self
                .readings()
                .into_iter()
                .any(|(_, reading)| reading.is_some_and(|reading| reading.read_at > hit.at));
            let until = hit.until();
            if !read_since && until > now {
                pauses.others.push(Pause::new(
                    until,
                    format!(
                        "{USAGE_LIMIT_ENDED} ({}) {}",
                        hit.why,
                        hit.what_is_waited_for()
                    ),
                ));
            }
        }
        if let Some(outage) = self.outage.as_ref().filter(|outage| outage.until > now) {
            let sessions = match outage.in_a_row {
                1 => String::from("a session"),
                many => format!("sessions {many} times in a row"),
            };
            pauses.others.push(Pause::new(
                outage.until,
                match &outage.sign_in {
                    Some(refused) => refused.to_string(),
                    None => format!("the provider could not serve {sessions} ({})", outage.why),
                },
            ));
        }
        pauses
    }
}

fn ahead_of(at: Timestamp, now: Timestamp) -> bool {
    at > now.saturating_add(READING_AHEAD).unwrap_or(now)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, EnumIter, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Plan {
    Claude,
    Codex,
}

impl Plan {
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub fn how_to_sign_in(self) -> String {
        let command = match self {
            Self::Claude => "claude auth login",
            Self::Codex => "codex login",
        };
        format!("run `{command}` as the user the lanes run as")
    }

    pub fn file(self, base: &Path) -> PathBuf {
        match self {
            Self::Claude => base.to_owned(),
            Self::Codex => {
                let mut path = base.as_os_str().to_owned();
                path.push(".codex");
                path.into()
            }
        }
    }

    pub fn of_every_worker(plans: impl IntoIterator<Item = Option<Plan>>) -> Option<Plan> {
        let mut plans = plans.into_iter();
        let first = plans.next().flatten()?;
        plans.all(|plan| plan == Some(first)).then_some(first)
    }

    pub fn with_level(
        self,
        store: &Store,
        factorys_percent: u32,
    ) -> Result<PlanWithLevel, tracker::Error> {
        self.with_level_of(store, None, factorys_percent)
    }

    pub fn with_level_for(
        self,
        store: &Store,
        unit: &Unit,
        factorys_percent: u32,
    ) -> Result<PlanWithLevel, tracker::Error> {
        self.with_level_of(store, Some(unit), factorys_percent)
    }

    fn with_level_of(
        self,
        store: &Store,
        unit: Option<&Unit>,
        factorys_percent: u32,
    ) -> Result<PlanWithLevel, tracker::Error> {
        let set = tracker::pause_setting(store.sql()?, self.name(), unit)?;
        let level = set
            .and_then(|setting| PauseLevel::set_by(&setting))
            .unwrap_or_else(|| PauseLevel::from(factorys_percent));
        Ok(PlanWithLevel { plan: self, level })
    }

    pub fn held_by_level(
        self,
        store: &Store,
        base: &Path,
        factorys_percent: u32,
        now: Timestamp,
    ) -> Result<HeldByLevel, tracker::Error> {
        let usage = read_usage(&self.file(base)).trusted(now);
        let why = |level: &PauseLevel| {
            let (window, pause) = usage.under_level(now, level)?;
            (!window.refused).then(|| self.names_itself_in(&pause.to_string()))
        };
        let window = usage.five_hour.map(|reading| reading.window);
        let mut held = HeldByLevel {
            every_other: why(&self.with_level(store, factorys_percent)?.level),
            until: window
                .map(|window| window.resets_at)
                .filter(|resets_at| *resets_at > now),
            paused_at_any_level: usage.pause(now, 0).is_some(),
            ..HeldByLevel::default()
        };
        for setting in tracker::pause_settings(store.sql()?, self.name())? {
            let Some(level) = PauseLevel::set_by(&setting) else {
                continue;
            };
            match setting.place {
                SettingPlace::Run(_) => {}
                SettingPlace::Kind(kind) => {
                    held.kinds.insert(kind, why(&level));
                }
                SettingPlace::Unit(unit) => {
                    held.units.insert(unit, why(&level));
                }
            }
        }
        Ok(held)
    }

    pub(crate) fn names_itself_in(self, why: &str) -> String {
        format!("{}: {why}", self.name())
    }

    pub fn named_in(why: &str) -> Option<(Plan, &str)> {
        Plan::iter().find_map(|plan| {
            why.strip_prefix(plan.name())?
                .strip_prefix(": ")
                .map(|why| (plan, why))
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanWithLevel {
    pub plan: Plan,
    pub level: PauseLevel,
}

impl PlanWithLevel {
    pub fn pause(&self, settings: &crate::Settings, now: Timestamp) -> Option<Pause> {
        self.pause_in(settings.usage_file.as_ref()?, now)
    }

    pub fn pause_in(&self, base: &Path, now: Timestamp) -> Option<Pause> {
        let plan = self.plan;
        let mut pause = read_usage(&plan.file(base)).pause(now, self.level.clone())?;
        pause.why = plan.names_itself_in(&pause.why);
        if pause
            .why
            .starts_with(&plan.names_itself_in(SIGN_IN_REFUSED))
        {
            pause.why = format!("{}: {}", pause.why, plan.how_to_sign_in());
        }
        Some(pause)
    }
}

pub fn usage_file() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(USAGE_FILE_ENV)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return Some(path);
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .map(|home| home.join(".local").join("state").join(USAGE_FILE))
}

pub fn read_usage(path: &Path) -> Usage {
    read_kept(path)
}

pub(crate) fn read_kept<T: Default + DeserializeOwned>(path: &Path) -> T {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(name: "usage.unreadable", path = %path.display(), why = %error, "usage.unreadable");
            }
            return T::default();
        }
    };
    serde_json::from_str(&text).unwrap_or_else(|error| {
        tracing::warn!(name: "usage.unreadable", path = %path.display(), why = %error, "usage.unreadable");
        T::default()
    })
}

pub(crate) fn write_kept(path: &Path, kept: &impl Serialize) -> Result<(), Error> {
    let io = |what: &'static str, path: &Path| {
        let path = path.to_path_buf();
        move |source| Error::Io { what, path, source }
    };
    let text = serde_json::to_string(kept)?;
    let partial = path.with_extension(format!("{}.partial", std::process::id()));
    std::fs::write(&partial, format!("{text}\n")).map_err(io("write", &partial))?;
    std::fs::rename(&partial, path).map_err(io("rename", &partial))?;
    Ok(())
}

pub(crate) fn change_usage(
    path: &Path,
    change: impl FnOnce(&mut Usage) -> bool,
) -> Result<(), Error> {
    change_kept(path, change)
}

pub(crate) fn change_kept<T: Default + DeserializeOwned + Serialize>(
    path: &Path,
    change: impl FnOnce(&mut T) -> bool,
) -> Result<(), Error> {
    let io = |what: &'static str, path: &Path| {
        let path = path.to_path_buf();
        move |source| Error::Io { what, path, source }
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io("create", dir))?;
    }
    let lock_path = path.with_extension("lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(io("open", &lock_path))?;
    lock.lock().map_err(io("lock", &lock_path))?;
    let mut kept = read_kept(path);
    if change(&mut kept) {
        write_kept(path, &kept)?;
    }
    Ok(())
}

pub fn take_reading(
    plan: Plan,
    path: &Path,
    limits: &RateLimits,
    read_at: Timestamp,
    now: Timestamp,
) -> Result<(), Error> {
    keep_readings(plan, path, limits, |usage| usage.take(limits, read_at, now))
}

pub(crate) fn take_last_reading(
    plan: Plan,
    path: &Path,
    limits: &RateLimits,
    ran: SessionRan,
    now: Timestamp,
) -> Result<(), Error> {
    keep_readings(plan, path, limits, |usage| {
        usage.take_last(limits, ran, now)
    })
}

fn keep_readings(
    plan: Plan,
    path: &Path,
    limits: &RateLimits,
    take: impl FnOnce(&mut Usage) -> bool,
) -> Result<(), Error> {
    if limits.is_empty() {
        return Ok(());
    }
    let mut moved = Vec::new();
    change_usage(path, |usage| {
        let before = usage.clone();
        let changed = take(usage);
        moved = usage.moved_since(&before);
        changed
    })?;
    for (window, kept, replaced) in moved {
        log_moved(plan, window, kept, replaced);
    }
    Ok(())
}

fn log_moved(plan: Plan, window: WindowName, kept: Reading, replaced: Option<Reading>) {
    tracing::debug!(
        name: "usage.read",
        provider = plan.name(),
        window = window.name(),
        used_percent = kept.window.used_percent,
        resets_at = %kept.window.resets_at,
        read_at = %kept.read_at,
        replaced_used_percent = replaced.map(|reading| reading.window.used_percent),
        replaced_resets_at = replaced.map(|reading| reading.window.resets_at.to_string()),
        replaced_read_at = replaced.map(|reading| reading.read_at.to_string()),
        "usage.read"
    );
}

pub fn take_limit_hit(path: &Path, why: &str, at: Timestamp, now: Timestamp) -> Result<(), Error> {
    change_usage(path, |usage| usage.hit_the_limit(why, at, now))
}

pub(crate) fn legal(changed: Result<bool, Illegal>) -> bool {
    changed.unwrap_or_else(|illegal| {
        tracing::warn!(name: "provider.illegal", why = %illegal, "provider.illegal");
        false
    })
}

pub fn take_outage(path: &Path, why: &str, ran: SessionRan, now: Timestamp) -> Result<(), Error> {
    change_usage(path, |usage| legal(usage.failed_to_serve(why, ran, now)))
}

pub fn take_sign_in_refused(
    path: &Path,
    why: &str,
    ran: SessionRan,
    now: Timestamp,
) -> Result<(), Error> {
    change_usage(path, |usage| {
        legal(usage.refused_the_sign_in(why, ran, now))
    })
}

pub fn take_served(path: &Path, since: Timestamp, now: Timestamp) -> Result<(), Error> {
    if read_usage(path).provider() == State::Serving {
        return Ok(());
    }
    change_usage(path, |usage| legal(usage.served(since, now)))
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};

    use machines::provider::State;
    use strum::IntoEnumIterator;

    use super::{
        LIMIT_WAIT, LimitHit, Plan, PlanWithLevel, RateLimits, Reading, SessionRan, Usage, Window,
        used_percent,
    };

    fn at(minutes: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + minutes * 60).unwrap()
    }

    fn window(used_percent: u32, resets_at: Timestamp) -> Window {
        Window {
            used_percent,
            resets_at,
            refused: false,
        }
    }

    #[test]
    fn a_share_is_rounded_up_so_92_and_a_half_used_is_under_8_left() {
        assert_eq!(used_percent(0.925), Some(93));
        assert_eq!(used_percent(0.07), Some(7));
        assert_eq!(used_percent(0.92), Some(92));
        assert_eq!(used_percent(f64::NAN), None);
    }

    #[test]
    fn under_the_share_left_pauses_until_the_reset_and_a_passed_reset_is_fresh() {
        let mut usage = Usage::default();
        let limits = RateLimits {
            five_hour: Some(window(93, at(60))),
            seven_day: Some(window(99, at(600))),
        };
        usage.take(&limits, at(0), at(0));
        let pause = usage.pause(at(1), 8).unwrap();
        assert_eq!(pause.until, at(60));
        assert!(pause.why.contains("7% of the 5-hour window"), "{pause}");
        assert_eq!(usage.pause(at(1), 7), None, "the week never pauses");
        assert_eq!(usage.pause(at(60), 8), None);
        assert_eq!(usage.used(super::WindowName::FiveHour, at(60)), Some(0));
    }

    #[test]
    fn each_window_keeps_its_newest_reading() {
        let mut usage = Usage::default();
        usage.take(
            &RateLimits {
                five_hour: Some(window(50, at(60))),
                seven_day: Some(window(10, at(600))),
            },
            at(5),
            at(5),
        );
        usage.take(
            &RateLimits {
                five_hour: None,
                seven_day: Some(window(11, at(600))),
            },
            at(6),
            at(6),
        );
        assert!(!usage.take(
            &RateLimits {
                five_hour: Some(window(95, at(60))),
                seven_day: None,
            },
            at(4),
            at(6),
        ));
        assert_eq!(usage.five_hour.unwrap().window.used_percent, 50);
        assert_eq!(usage.seven_day.unwrap().window.used_percent, 11);
    }

    #[test]
    fn a_refused_window_pauses_until_it_resets_even_the_week() {
        let usage = Usage {
            seven_day: Some(Reading {
                window: Window {
                    refused: true,
                    ..window(100, at(600))
                },
                read_at: at(0),
            }),
            ..Usage::default()
        };
        assert_eq!(usage.pause(at(1), 8).unwrap().until, at(600));
    }

    #[test]
    fn a_limit_hit_with_no_reading_since_pauses_for_the_limit_wait() {
        let mut usage = Usage {
            limit_hit: Some(LimitHit {
                at: at(10),
                why: String::from("You've hit your limit"),
                resets_at: None,
                just_after_a_reset: false,
            }),
            ..Usage::default()
        };
        assert_eq!(usage.pause(at(11), 8).unwrap().until, at(10) + LIMIT_WAIT);
        assert_eq!(usage.pause(at(10) + LIMIT_WAIT, 8), None);
        usage.take(
            &RateLimits {
                five_hour: Some(window(20, at(60))),
                seven_day: None,
            },
            at(12),
            at(12),
        );
        assert_eq!(
            usage.pause(at(13), 8),
            None,
            "a reading since says it is fine"
        );
    }

    fn refused_at(
        usage: &mut Usage,
        now: Timestamp,
        five_hour: Option<Window>,
        seven_day: Option<Window>,
    ) -> Timestamp {
        let limits = RateLimits {
            five_hour,
            seven_day,
        };
        usage.take(&limits, now, now);
        assert!(usage.hit_the_limit("limit", now, now));
        usage.pause(now, 8).unwrap().until
    }

    #[test]
    fn a_limit_hit_waits_for_the_latest_reset_of_a_used_up_window_and_at_most_the_limit_wait() {
        let refused = |resets_at| Window {
            refused: true,
            ..window(100, resets_at)
        };
        let used_up = |resets_at| window(100, resets_at);
        let whole = at(0) + LIMIT_WAIT;
        for (five_hour, seven_day, until) in [
            (Some(refused(at(2))), Some(window(40, at(600))), at(2)),
            (Some(refused(at(2))), Some(refused(at(5))), at(5)),
            (None, Some(used_up(at(2))), at(2)),
            (Some(used_up(at(2))), Some(used_up(at(600))), whole),
            (Some(window(40, at(2))), None, whole),
            (None, None, whole),
        ] {
            let mut usage = Usage::default();
            assert_eq!(
                refused_at(&mut usage, at(0), five_hour, seven_day),
                until,
                "{five_hour:?} {seven_day:?}"
            );
            assert_eq!(usage.pause(until, 8), None);
        }
    }

    #[test]
    fn a_limit_hit_without_a_reading_ends_at_the_reset_another_session_was_refused_until() {
        let mut usage = Usage::default();
        let refused = Window {
            refused: true,
            ..window(100, at(5))
        };
        refused_at(&mut usage, at(0), Some(refused), None);
        assert_eq!(refused_at(&mut usage, at(1), None, None), at(5));
    }

    #[test]
    fn lanes_refused_just_after_a_reset_wait_the_whole_limit_wait_whatever_reset_they_report() {
        let refused = |resets_at| Window {
            refused: true,
            ..window(100, resets_at)
        };
        for minutes_ahead in [0, 1] {
            let mut usage = Usage::default();
            assert_eq!(
                refused_at(&mut usage, at(0), Some(refused(at(2))), None),
                at(2)
            );
            for lane in 0..3 {
                let now = at(2) + SignedDuration::from_secs(lane);
                let reported = refused(at(2 + minutes_ahead));
                assert_eq!(
                    refused_at(&mut usage, now, Some(reported), None),
                    now + LIMIT_WAIT
                );
            }
        }
    }

    #[test]
    fn the_provider_read_from_a_pause_is_the_one_that_paused() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("usage.json");
        let mut settings = crate::Settings::new(
            "lane-1",
            Vec::new(),
            os::Build::of(b"build"),
            crate::Gh::on(crate::VirtualClock::new(jiff::Timestamp::UNIX_EPOCH)),
        );
        settings.usage_file = Some(base.clone());
        for plan in Plan::iter() {
            super::take_limit_hit(&plan.file(&base), "claude: codex: limit", at(0), at(0)).unwrap();
            let unnamed = super::read_usage(&plan.file(&base))
                .pause(at(1), settings.pause_below)
                .unwrap();
            let with_level = PlanWithLevel {
                plan,
                level: settings.pause_below.into(),
            };
            let pause = with_level.pause(&settings, at(1)).unwrap();
            assert_eq!(
                Plan::named_in(&pause.why),
                Some((plan, unnamed.why.as_str()))
            );
            assert_eq!(Plan::named_in(&unnamed.why), None);
        }
    }

    fn failed_at_once(usage: &mut Usage, now: Timestamp) -> bool {
        let ran = SessionRan {
            launched_at: now,
            ended_at: now,
            was_served: false,
        };
        usage.failed_to_serve("overloaded", ran, now).unwrap()
    }

    #[test]
    fn each_outage_in_a_row_doubles_the_wait_up_to_thirty_minutes_until_a_session_is_served() {
        let mut usage = Usage::default();
        let mut now = at(0);
        for minutes in [1, 2, 4, 8, 16, 30, 30] {
            assert!(failed_at_once(&mut usage, now));
            let pause = usage.pause(now, 8).unwrap();
            assert_eq!(pause.until, now + SignedDuration::from_mins(minutes));
            assert!(pause.why.contains("overloaded"), "{pause}");
            now = pause.until;
            assert_eq!(usage.pause(now, 8), None);
        }
        assert!(usage.served(now, now).unwrap());
        assert_eq!(usage.outage, None);
        assert!(failed_at_once(&mut usage, now));
        assert_eq!(
            usage.pause(now, 8).unwrap().until,
            now + SignedDuration::from_mins(1)
        );
    }

    #[test]
    fn a_refused_sign_in_stands_since_its_first_refusal_through_other_failures_until_one_is_served()
    {
        let mut usage = Usage::default();
        assert!(failed_at_once(&mut usage, at(0)));
        assert_eq!(usage.provider(), State::Out);
        let mut now = at(1);
        for minutes in [2, 4, 8] {
            let ran = SessionRan {
                launched_at: now,
                ended_at: now,
                was_served: false,
            };
            assert!(usage.refused_the_sign_in("no token", ran, now).unwrap());
            let pause = usage.pause(now, 8).unwrap();
            assert_eq!(pause.until, now + SignedDuration::from_mins(minutes));
            assert_eq!(
                pause.why,
                format!("{} since {} (no token)", tracker::SIGN_IN_REFUSED, at(1))
            );
            now = pause.until;
        }
        assert!(failed_at_once(&mut usage, now));
        assert_eq!(usage.provider(), State::SignedOut);
        let refused = usage.outage.as_ref().unwrap().sign_in.clone().unwrap();
        assert_eq!((refused.since, refused.why.as_str()), (at(1), "no token"));
        now = usage.pause(now, 8).unwrap().until;
        assert!(usage.served(now, now).unwrap());
        assert_eq!(usage.provider(), State::Serving);
    }

    #[test]
    fn sessions_launched_before_the_wait_ended_are_the_same_outage_and_never_double_the_wait() {
        let mut usage = Usage::default();
        assert!(failed_at_once(&mut usage, at(10)));
        let kept = usage.clone();
        let another_ends = |usage: &mut Usage, ended_at: Timestamp| {
            let ran = SessionRan {
                launched_at: at(5),
                ended_at,
                was_served: false,
            };
            usage
                .failed_to_serve("another lane's", ran, ended_at)
                .unwrap()
        };
        assert!(!another_ends(
            &mut usage,
            at(10) + SignedDuration::from_secs(30)
        ));
        assert_eq!(usage, kept);
        assert!(another_ends(&mut usage, at(13)));
        let outage = usage.outage.clone().unwrap();
        assert_eq!((outage.in_a_row, outage.until), (1, at(14)));
        assert!(failed_at_once(&mut usage, at(14)));
        assert_eq!(usage.outage.unwrap().in_a_row, 2);
    }

    #[test]
    fn staggered_lanes_whose_sessions_fail_slowly_still_reach_the_longest_wait() {
        let fails_after = SignedDuration::from_secs(180);
        for (lanes, offset) in [(1, 0), (2, 90), (3, 60), (8, 20)] {
            let mut usage = Usage::default();
            let mut wakes: Vec<Timestamp> = (0..lanes)
                .map(|lane| at(0) + SignedDuration::from_secs(lane * offset))
                .collect();
            let mut running: Vec<Timestamp> = Vec::new();
            let mut sessions = 0;
            for second in 0..4 * 60 * 60 {
                let now = at(0) + SignedDuration::from_secs(second);
                let (ended, still): (Vec<_>, Vec<_>) = running
                    .into_iter()
                    .partition(|launched_at| now >= *launched_at + fails_after);
                running = still;
                for launched_at in ended {
                    let ran = SessionRan {
                        launched_at,
                        ended_at: now,
                        was_served: false,
                    };
                    usage.failed_to_serve("overloaded", ran, now).unwrap();
                    wakes.push(now);
                }
                let pause = usage.pause(now, 8);
                wakes.retain(|wake| {
                    let launches = *wake <= now && pause.is_none();
                    if launches {
                        running.push(now);
                        sessions += 1;
                    }
                    !launches
                });
            }
            let outage = usage.outage.unwrap();
            assert_eq!(
                outage.until,
                outage.at + SignedDuration::from_mins(30),
                "{lanes} lanes: {outage:?}"
            );
            assert!(
                outage.in_a_row >= 10 && sessions <= 12 * lanes,
                "{lanes} lanes ran {sessions} sessions: {outage:?}"
            );
        }
    }

    #[test]
    fn a_session_that_was_served_and_then_dropped_starts_a_new_row() {
        let mut usage = Usage::default();
        let drops = |usage: &mut Usage, launched_at: Timestamp, ended_at: Timestamp| {
            let ran = SessionRan {
                launched_at,
                ended_at,
                was_served: true,
            };
            usage
                .failed_to_serve("stream idle timeout", ran, ended_at)
                .unwrap();
            let outage = usage.outage.clone().unwrap();
            (outage.in_a_row, outage.until)
        };
        assert!(failed_at_once(&mut usage, at(0)));
        assert!(failed_at_once(&mut usage, at(1)));
        assert_eq!(
            drops(&mut usage, at(0), at(4)),
            (2, at(6)),
            "it may have been served only before the outage"
        );
        assert_eq!(drops(&mut usage, at(6), at(10)), (1, at(11)));
        assert_eq!(drops(&mut usage, at(11), at(20)), (1, at(21)));
        assert!(failed_at_once(&mut usage, at(21)));
        assert_eq!(usage.outage.unwrap().in_a_row, 2);
    }

    #[test]
    fn a_session_known_served_only_before_the_wait_ended_does_not_end_the_outage() {
        let mut usage = Usage::default();
        assert!(failed_at_once(&mut usage, at(10)));
        assert!(!usage.served(at(5), at(12)).unwrap());
        assert!(usage.outage.is_some());
        let failed_late = SessionRan {
            launched_at: at(5),
            ended_at: at(13),
            was_served: false,
        };
        assert!(
            usage
                .failed_to_serve("another lane's", failed_late, at(13))
                .unwrap()
        );
        assert!(
            !usage.served(at(12), at(13)).unwrap(),
            "the last failure came after it"
        );
        assert!(usage.served(at(13), at(13)).unwrap());
        assert_eq!(usage.outage, None);
    }

    #[test]
    fn an_outage_dated_well_ahead_of_now_is_as_none() {
        let mut usage = Usage::default();
        assert!(failed_at_once(&mut usage, at(600)));
        assert_eq!(usage.pause(at(0), 8), None);
        assert!(failed_at_once(&mut usage, at(1)));
        assert_eq!(usage.outage.unwrap().in_a_row, 1);
    }

    #[test]
    fn a_reading_dated_well_ahead_of_now_is_as_none() {
        let mut usage = Usage::default();
        usage.take(
            &RateLimits {
                five_hour: Some(window(99, at(600))),
                seven_day: None,
            },
            at(0) + SignedDuration::from_hours(2),
            at(0) + SignedDuration::from_hours(2),
        );
        assert_eq!(usage.pause(at(0), 8), None);
        assert!(
            usage.take(
                &RateLimits {
                    five_hour: Some(window(97, at(600))),
                    seven_day: None,
                },
                at(1),
                at(1),
            ),
            "a reading dated well ahead does not block a real one"
        );
        assert_eq!(usage.pause(at(2), 8).unwrap().until, at(600));
    }

    #[test]
    fn a_reading_written_late_does_not_replace_a_newer_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wf").join("usage.json");
        let seven_day = |used| RateLimits {
            five_hour: None,
            seven_day: Some(window(used, at(6000))),
        };
        super::take_reading(Plan::Claude, &path, &seven_day(17), at(7), at(8)).unwrap();
        super::take_reading(Plan::Claude, &path, &seven_day(11), at(1), at(8)).unwrap();
        assert_eq!(
            super::read_usage(&path)
                .seven_day
                .unwrap()
                .window
                .used_percent,
            17
        );
    }

    #[test]
    fn a_limit_hit_written_late_does_not_replace_a_newer_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wf").join("usage.json");
        super::take_limit_hit(&path, "newer", at(7), at(8)).unwrap();
        super::take_limit_hit(&path, "older", at(1), at(8)).unwrap();
        assert_eq!(super::read_usage(&path).limit_hit.unwrap().why, "newer");
    }

    #[test]
    fn writers_on_one_file_each_keep_their_window() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wf").join("usage.json");
        std::thread::scope(|scope| {
            for n in 0..8u32 {
                let path = &path;
                scope.spawn(move || {
                    let limits = match n % 2 {
                        0 => RateLimits {
                            five_hour: Some(window(50 + n, at(600))),
                            seven_day: None,
                        },
                        _ => RateLimits {
                            five_hour: None,
                            seven_day: Some(window(10 + n, at(6000))),
                        },
                    };
                    super::take_reading(Plan::Claude, path, &limits, at(i64::from(n)), at(8))
                        .unwrap();
                });
            }
        });
        let kept = super::read_usage(&path);
        assert_eq!(kept.five_hour.unwrap().window.used_percent, 56);
        assert_eq!(kept.seven_day.unwrap().window.used_percent, 17);
    }
}
