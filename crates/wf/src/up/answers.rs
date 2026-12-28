use jiff::Timestamp;
use lane::Preview;
use os::{Installed, Lingering};
use serde::Serialize;
use tracker::{Run, RunFinish, RunSettings};

use super::fates::in_flight_lines;
use super::last_run::TakenOver;
use super::preview::InFlightLine;
use super::session_settings::{SettingShown, session_settings_line};
use super::settings::{SettingChange, beside_settings_line, ignored_settings_lines, setting_lines};
use super::sign_ins::{GithubSignIn, SignInLine, local_time, sign_in_lines};
use crate::output::Render;

#[derive(Debug, Serialize)]
pub struct UpLine {
    pub run: Run,
    pub new: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub taken_over: Option<TakenOver>,
    pub keeper: String,
    pub installed: &'static str,
    pub lingering: Lingering,
    #[serde(flatten)]
    pub github_sign_in: Option<GithubSignIn>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_words_warning: Option<String>,
    pub build: os::Build,
    pub moves: bool,
    pub restarts: bool,
    pub unit_scopes: Vec<String>,
    pub no_stack_lander: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outside_mine: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub session_settings: Vec<SettingShown>,
    pub settings: Vec<SettingChange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub beside_settings: Vec<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ignored_settings: Vec<SettingChange>,
    pub in_flight: Vec<Preview>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sign_ins: Vec<SignInLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub branch_rules: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub way_back: Option<crate::way_back::WayBack>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_way_back: Option<String>,
    #[serde(skip)]
    pub now: Timestamp,
}

pub const NO_STACK_LANDER: &str = "this run keeps no stack lander: finished pull requests land only while one runs, so unless another machine's run keeps it or it was started by hand, run up --stack-lander here";

pub enum Upped {
    Opened(Box<UpLine>),
    Previewed(InFlightLine),
    HeldUp(InFlightLine),
}

impl Upped {
    pub fn having_ignored(mut self, mut ignored: Vec<SettingChange>) -> Upped {
        let (settings, ignored_settings) = match &mut self {
            Upped::Opened(line) => (&line.settings, &mut line.ignored_settings),
            Upped::Previewed(line) | Upped::HeldUp(line) => {
                (&line.settings, &mut line.ignored_settings)
            }
        };
        ignored.retain(|one| settings.iter().all(|changed| changed.name != one.name));
        *ignored_settings = ignored;
        self
    }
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
        if let Some(line) = outside_mine_line(&self.outside_mine) {
            text.push_str(&format!("\n{line}"));
        }
        text.extend(session_settings_line(&self.session_settings));
        if self.moves {
            text.push_str(&format!(
                "\nthe keeper starts again on wf build {} and moves the lanes and lander onto it from {}; sessions keep running",
                self.build,
                shown_build(self.run.build.as_ref().map(|run| &run.build))
            ));
        }
        if self.restarts {
            text.push_str(
                "\nthe environment the run passes on changed, so the keeper starts each lane and lander again with it; sessions keep running",
            );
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
                "\nthese settings of the run changed:{}",
                setting_lines(&self.settings)
            ));
        }
        text.extend(ignored_settings_lines(&self.ignored_settings));
        text.extend(beside_settings_line(&self.beside_settings));
        text.push_str(&in_flight_lines(&self.in_flight, self.now));
        if let Some(warning) = logout_warning(&self.lingering) {
            text.push_str(&format!("\n{warning}"));
        }
        for line in &self.branch_rules {
            text.push_str(&format!("\n{line}"));
        }
        text.push_str(&sign_in_lines(
            self.github_sign_in.as_ref(),
            self.github_words_warning.as_deref(),
            &self.sign_ins,
        ));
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
    describe_settings(
        &run.settings(),
        run.out_of_work_at,
        run.finish.as_ref(),
        unit_scopes,
    )
}

pub(super) fn lanes_in_words(run: &RunSettings) -> String {
    let lanes = match run.lanes {
        1 => String::from("1 lane"),
        n => format!("{n} lanes"),
    };
    match kinds_in_words(run) {
        Some(kinds) => format!("{lanes} ({kinds})"),
        None => lanes,
    }
}

pub(crate) const MINE: &str =
    "issue lanes take only issues you approved or that are assigned to you";

pub(crate) fn outside_mine_line(kinds: &[String]) -> Option<String> {
    (!kinds.is_empty()).then(|| format!("--mine does not limit lanes of kind {}", kinds.join(", ")))
}

pub(super) fn describe_settings(
    run: &RunSettings,
    out_of_work_at: Option<Timestamp>,
    finish: Option<&RunFinish>,
    unit_scopes: &[String],
) -> String {
    let lanes = lanes_in_words(run);
    let until = match (run.until, out_of_work_at) {
        (_, Some(at)) => format!("out of work since {}", local_time(at)),
        (Some(until), None) => format!("until {}", local_time(until)),
        (None, None) => String::from("until down"),
    };
    let until = match finish {
        Some(finish) if finish.finished_at.is_some() => {
            format!(
                "ending, as what was in flight has finished, since {}",
                run.until.map(local_time).unwrap_or_default()
            )
        }
        Some(_) if run.until.is_some() => format!("{until} or until nothing is in flight"),
        Some(_) => String::from("until nothing is in flight"),
        None => until,
    };
    let until_empty = if run.until_empty && out_of_work_at.is_none() && finish.is_none() {
        " or until it is out of work"
    } else {
        ""
    };
    let hours = run
        .hours
        .map(|hours| format!(", claiming only in the hours {hours}"))
        .unwrap_or_default();
    let queue_cap = run
        .queue_cap
        .map(|cap| format!(", claiming nothing new while {cap} wait to land"))
        .unwrap_or_default();
    let only = if run.only.is_empty() {
        String::new()
    } else {
        format!(", only {}", run.only.join(", "))
    };
    let mine = if run.mine {
        format!(", {MINE} (--mine)")
    } else {
        String::new()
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
        "{lanes}{landers} {until}{until_empty} (grace {:#}){hours}{queue_cap}{only}{mine}{stack_lander}",
        run.grace
    )
}

fn kinds_in_words(run: &RunSettings) -> Option<String> {
    if run.kinds.is_empty() {
        return None;
    }
    let mut counted: Vec<(&str, u32)> = Vec::new();
    let unnamed = std::iter::repeat("the first kind");
    let kinds = run.kinds.iter().map(String::as_str).chain(unnamed);
    for (_, kind) in (0..run.lanes).zip(kinds) {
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

#[derive(serde::Serialize)]
pub struct Resized(pub Run);
impl Render for Resized {
    fn human(&self) -> String {
        format!("run {} now requests {} lanes", self.0.id, self.0.lanes)
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct Held(pub lane::HeldByHand);

impl Render for Held {
    fn human(&self) -> String {
        format!(
            "lanes of run {} claim nothing new {}. What is started goes on and lands",
            self.0.run,
            until_go_on(&self.0)
        )
    }
}

pub fn until_go_on(held: &lane::HeldByHand) -> String {
    held.until.map_or_else(
        || String::from("until go-on"),
        |until| format!("until {}, or go-on before that", local_time(until)),
    )
}

pub fn outside_hours_line(outside: &lane::OutsideHours) -> String {
    format!(
        "its lanes claim nothing new until {}, when the hours {} begin; up --hours none drops the hours",
        local_time(outside.until),
        outside.hours
    )
}

#[derive(Debug, Serialize)]
pub struct GoneOn {
    pub ended: lane::HeldByHand,
    pub still_held: Option<lane::ClaimsHeld>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outside_hours: Option<lane::OutsideHours>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub finishing: bool,
}

impl Render for GoneOn {
    fn human(&self) -> String {
        let run = self.ended.run;
        match (&self.still_held, &self.outside_hours) {
            (Some(held), _) => format!(
                "the hold set by hand on run {run} is over, but its lanes claim nothing new until {} at the latest: {}",
                local_time(held.until),
                held.why
            ),
            (None, Some(outside)) => format!(
                "the hold set by hand on run {run} is over, but {}",
                outside_hours_line(outside)
            ),
            (None, None) if self.finishing => format!(
                "the hold set by hand on run {run} is over, but its lanes claim nothing new, as down --once-landed ends the run: up keeps it open"
            ),
            (None, None) => format!("lanes of run {run} claim again"),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct Granted(pub tracker::Grant);

impl Render for Granted {
    fn human(&self) -> String {
        let tracker::Grant { run, action, .. } = &self.0;
        format!(
            "granted {action} in run {run}: whoever acts for the operator with --by may {} until the run ends",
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
