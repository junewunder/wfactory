#![allow(dead_code)]

use std::path::Path;

use cost::{Summary, Units, Usage, summary, units};
use jiff::{SignedDuration, Timestamp};
use lane::{Reviewed, Reviewer, Said, Transcript};
use store::Store;
use tracing_subscriber::layer::SubscriberExt;
use tracker::{Tracker, UnitId};

pub const TTL: SignedDuration = SignedDuration::from_hours(2);

pub fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

#[derive(Clone, Copy)]
pub enum Step {
    Ran(&'static str),
    Session(Tokens),
    Review(Tokens),
    ReviewWithoutReviewer,
    SessionInFlight,
}

#[derive(Clone, Copy)]
pub enum Tokens {
    Reported(u64, u64, u64),
    WithoutCached(u64, u64),
    Partial(u64, u64, u64),
    Unreported,
}

pub use Step::{Ran, Review, ReviewWithoutReviewer, Session, SessionInFlight};
pub use Tokens::{Partial, Reported, Unreported, WithoutCached};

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
        Reported(input, cached, output) | Partial(input, cached, output) => {
            (Some(input), Some(cached), Some(output))
        }
        WithoutCached(input, output) => (Some(input), None, Some(output)),
        Unreported => (None, None, None),
    };
    Transcript {
        input_tokens,
        cached_input_tokens,
        output_tokens,
        tokens_are_partial: matches!(tokens, Partial(..)),
        ..Transcript::default()
    }
}

pub struct Factory {
    pub dir: tempfile::TempDir,
    pub store: Store,
    pub seconds_a_step_takes: i64,
}

impl Factory {
    pub fn new() -> Factory {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
        let factory = Factory {
            dir,
            store,
            seconds_a_step_takes: 0,
        };
        factory.logging(|| {});
        factory
    }

    pub fn logging(&self, log: impl FnOnce()) {
        let (layer, guard) = logdb::open(
            &self.dir.path().join("log.db"),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), log);
        drop(guard);
    }

    pub fn tracker(&mut self) -> Tracker<'_> {
        Tracker::new(&mut self.store)
    }

    pub fn attempts(&mut self, unit: UnitId, second: i64, steps: &[Step]) -> u32 {
        let claim = self
            .tracker()
            .claim("lane", TTL, at(second))
            .unwrap()
            .unwrap();
        assert_eq!(claim.unit.id, unit);
        for (seq, step) in steps.iter().enumerate() {
            self.takes(unit, claim.attempt, seq, *step, second);
        }
        claim.attempt
    }

    fn takes(&self, unit: UnitId, attempt: u32, seq: usize, step: Step, second: i64) {
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, ?4, '{\"commit\":\"abc\"}', ?5)",
            rusqlite::params![unit.0, attempt, i64::try_from(seq).unwrap(), step.kind(), at(second).as_millisecond()],
        )
        .unwrap();
        let effect = sql.last_insert_rowid();
        if matches!(step, SessionInFlight) {
            return;
        }
        sql.execute(
            "UPDATE effect SET result = '{}', ended_at = ?2 WHERE id = ?1",
            [
                effect,
                at(second + self.seconds_a_step_takes).as_millisecond(),
            ],
        )
        .unwrap();
        self.logging(|| log_ended(unit, attempt, effect, step));
    }

    pub fn lands(&mut self, unit: UnitId, attempt: u32, second: i64) {
        self.takes(
            unit,
            attempt,
            99,
            Ran(tracker::PULL_REQUEST_LANDED_STEP),
            second,
        );
        self.tracker()
            .finish(unit, attempt, "landed", at(second))
            .unwrap();
    }

    pub fn adds(&mut self, title: &str) -> UnitId {
        self.tracker().add(title, "", "issue", at(0)).unwrap()
    }

    pub fn units(&self, since: Option<Timestamp>) -> Units {
        units(self.dir.path(), since).unwrap()
    }

    pub fn summary(&self, since: Option<Timestamp>) -> Summary {
        summary(self.dir.path(), since).unwrap()
    }
}

pub fn log_ended(unit: UnitId, attempt: u32, effect: i64, step: Step) {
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
            what_else: None,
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

pub fn used(sessions: u64, input: u64, cached: u64, output: u64) -> Usage {
    Usage {
        sessions,
        usage_unknown: 0,
        input_tokens: Some(input),
        cached_input_tokens: Some(cached),
        output_tokens: Some(output),
    }
}
