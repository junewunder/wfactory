use jiff::{SignedDuration, Timestamp};
use lane::Preview;
use os::Lingering;
use serde::Serialize;
use tracker::Run;

use super::answers::logout_warning;
use super::asked::AskedOfRun;
use super::fates::{in_flight_lines, in_the_way};
use super::last_run::TakenOver;
use super::session_settings::{
    SessionSettingChange, session_setting_change_lines, session_settings_to_open_with,
};
use super::settings::{
    EnvironmentChanges, SettingChange, beside_settings_line, ignored_settings_lines, setting_lines,
};
use super::sign_ins::{GithubSignIn, SignInLine, sign_in_lines};
use crate::output::Render;

pub const PREVIEW_DIR_PREFIX: &str = ".up-preview-";
pub const PREVIEW_HOLDER: &str = "up-preview";

#[derive(Debug, Serialize)]
pub struct InFlightLine {
    #[serde(flatten)]
    pub asked: AskedOfRun,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outside_mine: Vec<String>,
    pub build: os::Build,
    pub run_build: Option<os::Build>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub taken_over: Option<TakenOver>,
    pub moves: bool,
    pub restarts: bool,
    pub settings: Vec<SettingChange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub beside_settings: Vec<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ignored_settings: Vec<SettingChange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub session_settings: Vec<SessionSettingChange>,
    pub hands_back: usize,
    pub diverges: usize,
    pub cannot_tell: usize,
    pub in_flight: Vec<Preview>,
    pub lingering: Lingering,
    #[serde(flatten)]
    pub github_sign_in: Option<GithubSignIn>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_words_warning: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sign_ins: Vec<SignInLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub branch_rules: Vec<String>,
    #[serde(skip)]
    pub now: Timestamp,
}

#[derive(Default)]
pub struct InFlight {
    pub run: Option<Run>,
    pub restarts: bool,
    pub changes: EnvironmentChanges,
    pub units: Vec<Preview>,
    pub grants: Vec<tracker::Grant>,
    pub session_settings: Vec<tracker::Setting>,
    pub replayed: Option<tracker::ReplayedUpTo>,
}

impl InFlightLine {
    pub fn held_up(&self) -> usize {
        self.hands_back + self.diverges + self.cannot_tell
    }

    pub fn telling_what_it_takes_over(self, taken_over: Option<TakenOver>) -> InFlightLine {
        InFlightLine { taken_over, ..self }
    }

    pub fn telling_session_settings(
        self,
        new: &[tracker::NewSetting],
        was_set: &[tracker::Setting],
    ) -> InFlightLine {
        InFlightLine {
            session_settings: new
                .iter()
                .map(|new| SessionSettingChange::between(was_set, new))
                .collect(),
            ..self
        }
    }
}

impl InFlight {
    pub fn moves(&self, build: &os::Build) -> bool {
        !self.run.as_ref().is_some_and(|run| run.on_build(build))
    }

    pub fn may_be_held_up(&self, build: &os::Build) -> bool {
        self.moves(build) || self.restarts || !self.changes.settings.is_empty()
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
        asked: AskedOfRun,
        build: os::Build,
        lingering: Lingering,
        github_sign_in: Option<GithubSignIn>,
        sign_ins: Vec<SignInLine>,
        now: Timestamp,
    ) -> InFlightLine {
        InFlightLine {
            moves: self.run.is_some() && self.moves(&build),
            hands_back: self.hands_back(),
            diverges: self.diverges(),
            cannot_tell: self.holds_up() - self.hands_back() - self.diverges(),
            taken_over: None,
            session_settings: Vec::new(),
            run_build: self
                .run
                .as_ref()
                .and_then(|run| run.build.as_ref().map(|run| run.build.clone())),
            asked,
            outside_mine: Vec::new(),
            build,
            restarts: self.restarts,
            settings: self.changes.settings,
            beside_settings: self.changes.beside_settings,
            ignored_settings: Vec::new(),
            in_flight: self.units,
            lingering,
            github_sign_in,
            github_words_warning: None,
            sign_ins,
            branch_rules: Vec::new(),
            now,
        }
    }
}

pub const LANES_KEEP_TAKING: &str = "up moved nothing: lanes or landers took more each time it had replayed what is in flight. Run it with --when-quiet 2h --hold-claims, so that lanes claim nothing new meanwhile";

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

pub fn why_claims_are_held(first: &InFlight, build: &os::Build) -> String {
    if first.moves(build) {
        return format!("up waits to move the run onto wf build {build}");
    }
    let named: Vec<&str> = first
        .changes
        .settings
        .iter()
        .map(|change| change.name.as_str())
        .chain(first.changes.beside_settings.iter().copied())
        .collect();
    let change = "up waits to change the environment the run passes on";
    if named.is_empty() {
        return String::from(change);
    }
    format!("{change} ({})", named.join(", "))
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

pub const PREVIEW_FAILED: &str = "up could not replay the units in flight to say which this wf build would hand back, so it moved nothing; run up again with --hand-back to move without knowing";

impl Render for InFlightLine {
    fn human(&self) -> String {
        let opens = matches!(self.asked, AskedOfRun::Opens(_));
        let mut text = match &self.asked {
            AskedOfRun::Opens(run) => run.text(&self.build),
            AskedOfRun::Changes(run) => run.text(),
        };
        if let Some(line) = super::outside_mine_line(&self.outside_mine) {
            text.push_str(&format!("\n{line}"));
        }
        text.push('\n');
        let of_the_units = if opens {
            String::from(if self.in_flight.is_empty() {
                "no unit is in flight"
            } else {
                "the units in flight fare so:"
            })
        } else if !self.moves && self.restarts {
            let fare = if self.in_flight.is_empty() {
                "no unit is in flight"
            } else {
                "the units in flight then fare so:"
            };
            format!(
                "the run is on wf build {} already, so up moves no lane to another. The environment the run passes on changes, so the keeper starts each lane and lander again with it. Sessions keep running, and {fare}",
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
        if let Some(taken_over) = &self.taken_over {
            text.push_str(&format!("{}\n", taken_over.human()));
        }
        text.push_str(&of_the_units);
        if opens || self.moves || self.restarts || !self.settings.is_empty() {
            text.push_str(&in_flight_lines(&self.in_flight, self.now));
        }
        if !self.settings.is_empty() {
            text.push_str(&format!(
                "\nthe run's settings that change:{}",
                setting_lines(&self.settings)
            ));
        }
        text.extend(ignored_settings_lines(&self.ignored_settings));
        text.extend(beside_settings_line(&self.beside_settings));
        text.push_str(&if opens {
            session_settings_to_open_with(&self.session_settings)
        } else {
            session_setting_change_lines(&self.session_settings)
        });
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

#[cfg(test)]
mod tests {
    use super::{EnvironmentChanges, InFlight, why_claims_are_held};

    #[test]
    fn held_claims_name_what_changes_and_say_no_empty_list_when_an_earlier_up_wrote_it_already() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let build = os::Build::of(b"build");
        let at = jiff::Timestamp::UNIX_EPOCH;
        let mut runs = tracker::Runs::new(&mut store);
        let lanes = tracker::Up {
            lanes: Some(1),
            ..tracker::Up::default()
        };
        let run = runs.up(&lanes, at).unwrap().run;
        let run = runs.move_to_build(&run, &build, || at).unwrap();
        let why = |beside_settings| {
            let first = InFlight {
                run: Some(run.clone()),
                restarts: true,
                changes: EnvironmentChanges {
                    beside_settings,
                    ..EnvironmentChanges::default()
                },
                ..InFlight::default()
            };
            why_claims_are_held(&first, &build)
        };
        assert_eq!(
            why(vec!["PATH"]),
            "up waits to change the environment the run passes on (PATH)"
        );
        assert_eq!(
            why(Vec::new()),
            "up waits to change the environment the run passes on"
        );
    }
}
