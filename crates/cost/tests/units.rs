#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use cost::{Units, Usage, units};
use jiff::{SignedDuration, Timestamp};
use lane::{Reviewed, Reviewer, Said, Transcript};
use store::Store;
use tracing_subscriber::layer::SubscriberExt;
use tracker::{Runs, Tracker, UnitId};

const TTL: SignedDuration = SignedDuration::from_hours(2);

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

#[derive(Clone, Copy)]
enum Step {
    Ran(&'static str),
    Session(Tokens),
    Review(Tokens),
    ReviewWithoutReviewer,
    SessionInFlight,
}

#[derive(Clone, Copy)]
enum Tokens {
    Reported(u64, u64, u64),
    WithoutCached(u64, u64),
    Unreported,
}

use Step::{Ran, Review, ReviewWithoutReviewer, Session, SessionInFlight};
use Tokens::{Reported, Unreported, WithoutCached};

impl Step {
    fn kind(self) -> &'static str {
        match self {
            Ran(kind) => kind,
            Session(_) | SessionInFlight => "session",
            Review(_) | ReviewWithoutReviewer => "review",
        }
    }
}

fn transcript(tokens: Tokens) -> Transcript {
    let (input_tokens, cached_input_tokens, output_tokens) = match tokens {
        Reported(input, cached, output) => (Some(input), Some(cached), Some(output)),
        WithoutCached(input, output) => (Some(input), None, Some(output)),
        Unreported => (None, None, None),
    };
    Transcript {
        input_tokens,
        cached_input_tokens,
        output_tokens,
        ..Transcript::default()
    }
}

struct Factory {
    dir: tempfile::TempDir,
    store: Store,
}

impl Factory {
    fn new() -> Factory {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
        let factory = Factory { dir, store };
        factory.logging(|| {});
        factory
    }

    fn logging(&self, log: impl FnOnce()) {
        let (layer, guard) = logdb::open(
            &self.dir.path().join("log.db"),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), log);
        drop(guard);
    }

    fn tracker(&mut self) -> Tracker<'_> {
        Tracker::new(&mut self.store)
    }

    fn attempts(&mut self, unit: UnitId, second: i64, steps: &[Step]) -> u32 {
        let claim = self
            .tracker()
            .claim("lane", TTL, at(second))
            .unwrap()
            .unwrap();
        assert_eq!(claim.unit.id, unit);
        for (seq, step) in steps.iter().enumerate() {
            self.takes(unit, claim.attempt, seq, *step);
        }
        claim.attempt
    }

    fn takes(&self, unit: UnitId, attempt: u32, seq: usize, step: Step) {
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, ?4, '{\"commit\":\"abc\"}', 0)",
            rusqlite::params![unit.0, attempt, i64::try_from(seq).unwrap(), step.kind()],
        )
        .unwrap();
        let effect = sql.last_insert_rowid();
        if matches!(step, SessionInFlight) {
            return;
        }
        sql.execute(
            "UPDATE effect SET result = '{}', ended_at = 1 WHERE id = ?1",
            [effect],
        )
        .unwrap();
        self.logging(|| log_ended(unit, attempt, effect, step));
    }

    fn lands(&mut self, unit: UnitId, attempt: u32, second: i64) {
        self.takes(unit, attempt, 99, Ran(tracker::PULL_REQUEST_LANDED_STEP));
        self.tracker()
            .finish(unit, attempt, "landed", at(second))
            .unwrap();
    }

    fn adds(&mut self, title: &str) -> UnitId {
        self.tracker().add(title, "", "issue", at(0)).unwrap()
    }

    fn units(&self, since: Option<Timestamp>) -> Units {
        units(self.dir.path(), since).unwrap()
    }
}

fn log_ended(unit: UnitId, attempt: u32, effect: i64, step: Step) {
    let review = |reviewer: Option<&Transcript>| {
        lane::log_review_ended(&lane::ReviewEnded {
            unit,
            attempt,
            effect,
            reviewed: &Reviewed::NoVerdict {
                why: String::from("fixture"),
            },
            session: None,
            diffed_from: None,
            reviewer: reviewer.map(|transcript| Reviewer {
                job: jobs::JobId(effect),
                workspace: Path::new("/w"),
                submit_command: &[],
                transcript,
            }),
        });
    };
    match step {
        Session(tokens) => lane::log_session_ended(&lane::SessionEnded {
            unit,
            attempt,
            effect,
            job: jobs::JobId(effect),
            workspace: Path::new("/w"),
            submit_command: &[],
            said: &Said::Silent,
            transcript: &transcript(tokens),
        }),
        Review(tokens) => review(Some(&transcript(tokens))),
        ReviewWithoutReviewer => review(None),
        Ran(_) | SessionInFlight => {}
    }
}

fn used(sessions: u64, input: u64, cached: u64, output: u64) -> Usage {
    Usage {
        sessions,
        usage_unknown: 0,
        input_tokens: Some(input),
        cached_input_tokens: Some(cached),
        output_tokens: Some(output),
    }
}

fn lands_on_its_third_attempt(factory: &mut Factory) -> UnitId {
    let unit = factory.adds("Greet the world");
    let first = factory.attempts(
        unit,
        1,
        &[
            Ran("workspace"),
            Session(Reported(1, 10, 100)),
            Ran("check"),
        ],
    );
    factory
        .tracker()
        .release(unit, first, "the gate failed", at(2))
        .unwrap();
    let second = factory.attempts(
        unit,
        3,
        &[
            Session(Reported(2, 20, 200)),
            Ran("check"),
            Review(Reported(4, 40, 400)),
            Session(Reported(8, 80, 800)),
        ],
    );
    factory
        .tracker()
        .release(unit, second, "the fix failed", at(4))
        .unwrap();
    let third = factory.attempts(
        unit,
        5,
        &[
            Session(Reported(16, 160, 1600)),
            Ran("pull_request"),
            Session(Reported(32, 320, 3200)),
            Review(Reported(64, 640, 6400)),
        ],
    );
    assert_eq!(third, 3);
    factory.lands(unit, third, 100);
    unit
}

#[test]
fn a_unit_landed_on_its_third_attempt_shows_every_attempts_sessions_under_their_steps() {
    let mut factory = Factory::new();
    let unit = lands_on_its_third_attempt(&mut factory);
    let shown = factory.units(None);
    let [landed] = &shown.landed.units[..] else {
        panic!("{shown:?}");
    };
    assert_eq!((landed.unit, landed.state.as_str()), (unit, "done"));
    let figures = landed.figures;
    assert_eq!(
        (figures.attempts_counted, figures.attempts_not_counted),
        (3, 0)
    );
    assert_eq!(figures.implementation, used(3, 19, 190, 1900));
    assert_eq!(figures.repair, used(2, 40, 400, 4000));
    assert_eq!(figures.review, used(2, 68, 680, 6800));
    assert_eq!(
        figures.total,
        used(7, 127, 1270, 12700),
        "Read every attempt of the unit, not only its last"
    );
    assert_eq!(shown.landed.totals, figures);
    assert!(shown.in_flight.units.is_empty() && shown.ended_without_landing.units.is_empty());
}

#[test]
fn a_session_that_reported_no_usage_is_unknown_and_its_totals_say_so() {
    let mut factory = Factory::new();
    let unit = factory.adds("Greet the world");
    factory.attempts(
        unit,
        1,
        &[
            Session(Reported(1000, 2000, 3000)),
            Session(Unreported),
            Session(WithoutCached(7, 7)),
            SessionInFlight,
        ],
    );
    let shown = factory.units(None);
    let expected = Usage {
        sessions: 4,
        usage_unknown: 3,
        input_tokens: Some(1007),
        cached_input_tokens: Some(2000),
        output_tokens: Some(3007),
    };
    assert_eq!(shown.in_flight.units[0].figures.total, expected);
    assert_eq!(shown.in_flight.totals.total, expected);
    let human = shown.human();
    let total = human
        .lines()
        .find(|line| line.ends_with("total, in flight"))
        .unwrap();
    assert!(
        total.contains("at least 1,007") && total.contains("at least 2,000"),
        "{human}"
    );
}

#[test]
fn a_unit_whose_sessions_reported_nothing_shows_unknown_and_never_zero_tokens() {
    let mut factory = Factory::new();
    let unit = factory.adds("Greet the world");
    factory.attempts(unit, 1, &[Session(Unreported)]);
    let shown = factory.units(None);
    let total = shown.in_flight.totals.total;
    assert_eq!(
        (total.sessions, total.usage_unknown, total.input_tokens),
        (1, 1, None)
    );
    let human = shown.human();
    let row = human
        .lines()
        .find(|line| line.ends_with(&format!("Greet the world ({unit})")))
        .unwrap();
    assert_eq!(row.matches("unknown").count(), 3, "{human}");
}

#[test]
fn a_stuck_unit_is_under_ended_without_landing_and_in_no_landed_total() {
    let mut factory = Factory::new();
    lands_on_its_third_attempt(&mut factory);
    let landed_alone = factory.units(None).landed;
    let stuck = factory.adds("Never lands");
    let attempt = factory.attempts(stuck, 200, &[Session(Reported(5, 6, 7))]);
    factory
        .tracker()
        .escalate(stuck, attempt, "cannot", at(201))
        .unwrap();
    let shown = factory.units(None);
    assert_eq!(shown.landed, landed_alone);
    let [ended] = &shown.ended_without_landing.units[..] else {
        panic!("{shown:?}");
    };
    assert_eq!((ended.unit, ended.state.as_str()), (stuck, "stuck"));
    assert_eq!(shown.ended_without_landing.totals.total, used(1, 5, 6, 7));
}

#[test]
fn a_unit_done_without_landing_is_not_landed() {
    let mut factory = Factory::new();
    let unit = factory.adds("Only reports");
    let attempt = factory.attempts(unit, 1, &[Session(Reported(5, 6, 7))]);
    factory
        .tracker()
        .finish(unit, attempt, "reported", at(2))
        .unwrap();
    let shown = factory.units(None);
    assert!(shown.landed.units.is_empty());
    assert_eq!(shown.ended_without_landing.units[0].unit, unit);
}

#[test]
fn since_picks_units_and_keeps_all_a_picked_unit_used() {
    let mut factory = Factory::new();
    lands_on_its_third_attempt(&mut factory);
    let stuck = factory.adds("Never lands");
    let attempt = factory.attempts(stuck, 200, &[Session(Reported(5, 6, 7))]);
    factory
        .tracker()
        .escalate(stuck, attempt, "cannot", at(201))
        .unwrap();
    factory
        .tracker()
        .note(stuck, "looked at it", at(500))
        .unwrap();
    let open = factory.adds("Still going");
    factory.attempts(open, 202, &[]);
    let whole = factory.units(None);
    let at_the_landing = factory.units(Some(at(100)));
    assert_eq!(at_the_landing.landed, whole.landed);
    let later = factory.units(Some(at(150)));
    assert!(later.landed.units.is_empty());
    assert_eq!(later.ended_without_landing, whole.ended_without_landing);
    let after_the_note = factory.units(Some(at(300)));
    assert!(
        after_the_note.ended_without_landing.units.is_empty(),
        "A note on a stuck unit is not when it got stuck"
    );
    assert_eq!(after_the_note.in_flight.units[0].unit, open);
}

#[test]
fn an_attempt_that_did_not_count_is_shown_apart_and_its_usage_kept() {
    let mut factory = Factory::new();
    let unit = factory.adds("Greet the world");
    let first = factory.attempts(unit, 1, &[Session(Reported(1, 1, 1))]);
    Runs::new(&mut factory.store)
        .do_not_count(unit, first, "the provider was out", at(2))
        .unwrap();
    factory
        .tracker()
        .release(unit, first, "the provider was out", at(3))
        .unwrap();
    factory.attempts(unit, 4, &[Session(Reported(2, 2, 2))]);
    let figures = factory.units(None).in_flight.units[0].figures;
    assert_eq!(
        (figures.attempts_counted, figures.attempts_not_counted),
        (1, 1)
    );
    assert_eq!(figures.total, used(2, 3, 3, 3));
}

#[test]
fn a_review_no_reviewer_ran_for_is_no_session() {
    let mut factory = Factory::new();
    let unit = factory.adds("Greet the world");
    factory.attempts(unit, 1, &[ReviewWithoutReviewer]);
    let figures = factory.units(None).in_flight.units[0].figures;
    assert_eq!(figures.total, Usage::default());
}

#[test]
fn a_session_logged_twice_after_a_crash_counts_once() {
    let mut factory = Factory::new();
    let unit = factory.adds("Greet the world");
    let attempt = factory.attempts(unit, 1, &[Session(Reported(1, 2, 3))]);
    let effect = factory
        .store
        .sql()
        .unwrap()
        .query_row("SELECT id FROM effect", [], |row| row.get(0))
        .unwrap();
    factory.logging(|| log_ended(unit, attempt, effect, Session(Reported(1, 2, 3))));
    let figures = factory.units(None).in_flight.units[0].figures;
    assert_eq!(figures.total, used(1, 1, 2, 3));
}
