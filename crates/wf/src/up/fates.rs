use jiff::Timestamp;
use lane::{Fate, Preview, PutBack};
use machines::unit::State;

pub(super) fn in_the_way(unit: &Preview) -> String {
    let owner = if unit.waits_on_owner {
        ", which goes on only once the owner acts"
    } else {
        ""
    };
    format!("unit {} {:?}{owner}", unit.unit, unit.title)
}

pub(super) fn in_flight_lines(units: &[Preview], now: Timestamp) -> String {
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
            "keeps what runs at step {step} under the prompt and settings it began with; the next one gets the new ones"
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
    let tools = if unit.exchanges_tools {
        "; its running session keeps its tools: at its next call its tool server is exchanged for one of this wf build"
    } else {
        ""
    };
    format!(
        "  unit {} {:?} (attempt {}, {}): {fate}{tools}{owner}",
        unit.unit, unit.title, unit.attempt, unit.state
    )
}

#[cfg(test)]
mod tests {
    use lane::{Fate, Preview, PutBack};
    use machines::unit::State;

    use super::super::asked::{AskedOfRun, RunToOpen};
    use super::super::preview::{InFlight, WaitedForQuiet, hand_back_refused};
    use crate::output::Render;

    fn opens_a_run() -> AskedOfRun {
        let up = tracker::Up {
            lanes: Some(1),
            ..tracker::Up::default()
        };
        let owner = tracker::Acting::default();
        let allowed = up.allowed((None, None), (&owner, &[]), jiff::Timestamp::UNIX_EPOCH);
        AskedOfRun::Opens(RunToOpen {
            settings: allowed.unwrap().settings,
            unit_scopes: Vec::new(),
            no_stack_lander: false,
            default_worker: String::from("script"),
        })
    }

    fn of_units(text: &str) -> Vec<&str> {
        let lines = text.lines();
        lines.filter(|line| line.starts_with("  unit ")).collect()
    }

    #[test]
    fn the_preview_keeps_the_github_login_and_the_logout_warning_under_their_own_names() {
        use crate::up::{GithubSignIn, SignInLostAtReboot};

        let json = |sign_in| {
            let line = InFlight::default().line(
                opens_a_run(),
                os::Build::of(b"next"),
                os::Lingering::On,
                sign_in,
                Vec::new(),
                jiff::Timestamp::UNIX_EPOCH,
            );
            serde_json::to_value(line).unwrap()
        };
        let plain = json(None);
        assert!(plain.get("github_login").is_none());
        assert!(plain.get("sign_in_lost_at_reboot").is_none());
        let login = json(Some(GithubSignIn::GithubLogin(String::from("writer"))));
        assert_eq!(login["github_login"], "writer");
        let lost = SignInLostAtReboot::of("git.example.test");
        let warning = json(Some(GithubSignIn::SignInLostAtReboot(lost)));
        assert_eq!(
            warning["sign_in_lost_at_reboot"]["host"],
            "git.example.test"
        );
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
            exchanges_tools: false,
            waits_on_owner: false,
            put_back: None,
            fate,
        }
    }

    #[test]
    fn up_names_each_unit_in_flight_and_for_one_handed_back_how_long_its_session_ran() {
        let now = jiff::Timestamp::from_second(1_800_000_000 + 57 * 60).unwrap();
        let line = InFlight {
            replayed: None,
            run: None,
            restarts: false,
            changes: Default::default(),
            grants: Vec::new(),
            session_settings: Vec::new(),
            units: vec![
                in_flight(Fate::CarriesOn {
                    step: Some(4),
                    step_kind: Some(String::from("session")),
                    begun: true,
                }),
                Preview {
                    exchanges_tools: true,
                    ..in_flight(Fate::KeepsItsSession { step: 1 })
                },
                in_flight(Fate::HandedBack {
                    step: 3,
                    why: String::from("the check's command changed"),
                }),
            ],
        }
        .line(
            opens_a_run(),
            os::Build::of(b"next"),
            os::Lingering::On,
            None,
            Vec::new(),
            now,
        );
        assert_eq!(line.hands_back, 1);
        let text = line.human();
        assert_eq!(
            of_units(&text),
            [
                r#"  unit 3 "fix the greeting" (attempt 2, claimed): carries on with step 4 (session), already begun"#,
                r#"  unit 3 "fix the greeting" (attempt 2, claimed): keeps what runs at step 1 under the prompt and settings it began with; the next one gets the new ones; its running session keeps its tools: at its next call its tool server is exchanged for one of this wf build"#,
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
            replayed: None,
            run: None,
            restarts: false,
            changes: Default::default(),
            grants: Vec::new(),
            session_settings: Vec::new(),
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
                opens_a_run(),
                os::Build::of(b"next"),
                os::Lingering::On,
                None,
                Vec::new(),
                jiff::Timestamp::UNIX_EPOCH,
            )
            .human();
        assert_eq!(
            of_units(&text),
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
}
