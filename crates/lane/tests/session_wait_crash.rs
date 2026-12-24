#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use jiff::SignedDuration;
use lane::{
    Ask, Clock, Cx, Mode, Outcome, OwnerQuestion, Programs, Said, Stop, Submitted, Verdict,
};
use os::Observed;
use support::crash_points::{
    at_every_point, every_one_resumed, interrupted, panic_at, points_of, unit_events,
};
use support::{
    GREETING, Harness, SessionPlan, exited, greeting_checks, outcome_of, outcome_of_land,
    prompt_of, quiet_crashes, starts_of,
};
use tracker::{NewUnit, QuestionId, QuestionRef, Tracker, Unit, UnitId};

const UNIT: UnitId = UnitId(1);
const QUESTION: QuestionId = QuestionId(1);
const HALF_DONE: &str = "half-done.txt";
const BUILD: &str = "build";
const LINT: &str = "lint";
const RUNNING: Observed = Observed::Running {
    pid: 11,
    memory_in_use: None,
};

const BEFORE_THE_SUBMISSION: &str = "before the submission";

const INSIDE: &[&str] = &[
    "before the submission: inside workspace",
    "before the submission: inside session",
    "between the submission and the wait: inside session",
    "between the submission and the wait: inside wait",
    "after the wait began: inside wait",
    "after the wait ended: inside wait",
    "after the wait ended: inside session",
    "after the wait ended: inside check",
    "after the wait ended: inside rebase",
    "after the wait ended: inside push",
];

const INSIDE_THE_SESSIONS_AND_THE_WAIT: &[&str] = &[
    "before the submission: inside session",
    "between the submission and the wait: inside session",
    "between the submission and the wait: inside wait",
    "after the wait began: inside wait",
    "after the wait ended: inside wait",
    "after the wait ended: inside session",
];

#[derive(Clone, Copy)]
struct Story {
    kind: &'static str,
    first_session: fn() -> SessionPlan,
    hears: &'static str,
    ends_as: &'static [(&'static str, &'static str)],
    crashes_only_in: Option<&'static [&'static str]>,
}

fn session(starts: &[&str]) -> SessionPlan {
    SessionPlan {
        writes: vec![(String::from(HALF_DONE), String::from("half done"))],
        starts: starts.iter().map(|name| (*name).to_owned()).collect(),
        then: vec![RUNNING, exited(0)],
        ..SessionPlan::default()
    }
}

const ASKS_THE_OWNER: Story = Story {
    kind: "asks",
    first_session: || SessionPlan {
        asks: vec![OwnerQuestion {
            question: String::from("Which greeting?"),
            ..OwnerQuestion::default()
        }],
        submits: vec![(Submitted::Needs, String::from("Which greeting?"))],
        ..session(&[])
    },
    hears: "- q:1 \"Which greeting?\": the owner answered: hello, world",
    ends_as: &[
        ("the unit did", "claim suspend resume finish"),
        (
            "its steps",
            "1:workspace 1:session 1:wait 1:session 1:check 1:rebase 1:push",
        ),
        ("commits on the remote", "3"),
        ("files on the remote", "greeting.txt half-done.txt"),
        ("the greeting on the remote", "hello, world"),
        ("times each session heard", "[0, 1]"),
        ("it waited on", r#"[{"question":{"id":1}}]"#),
        ("questions", "Which greeting? answered"),
        ("rows in asked", "q:1"),
        ("commands started", "{\"check-greeting\": 1, \"claude\": 2}"),
        ("jobs of the session", ""),
    ],
    crashes_only_in: None,
};

const WAITS_ON_A_JOB: Story = Story {
    kind: "builds",
    first_session: || SessionPlan {
        waits: Some(String::from("I will read the build's log when it ends")),
        ..session(&[BUILD, LINT])
    },
    hears: "- the job build (job 2) succeeded (exit 0), after ",
    ends_as: &[
        ("the unit did", "claim suspend resume finish"),
        (
            "its steps",
            "1:workspace 1:session 1:wait 1:session 1:check 1:rebase 1:push",
        ),
        ("commits on the remote", "3"),
        ("files on the remote", "greeting.txt half-done.txt"),
        ("the greeting on the remote", "hello, world"),
        ("times each session heard", "[0, 1]"),
        ("it waited on", r#"[{"job":2}]"#),
        ("questions", ""),
        ("rows in asked", ""),
        (
            "commands started",
            "{\"build\": 1, \"check-greeting\": 1, \"claude\": 2, \"lint\": 1}",
        ),
        ("jobs of the session", "build exited, lint stopped"),
    ],
    crashes_only_in: Some(&["session 1", "wait 1", "session 2"]),
};

fn job(name: &str) -> lane::Run {
    lane::Run {
        name: name.to_owned(),
        command: vec![name.to_owned()],
        time_limit: SignedDuration::from_mins(30),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    }
}

fn settle_check_and_land(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let ask = Ask {
        may_start: vec![job(BUILD), job(LINT)],
        ..support::ask(&unit.body)
    };
    let candidate = match outcome_of(cx.session_until_settled(&workspace, &ask, 2)?) {
        Ok(outcome) => return Ok(outcome),
        Err(Said::Done { candidate, .. }) => candidate,
        Err(other) => unreachable!("{other:?}"),
    };
    match cx.check(&workspace, &candidate, &greeting_checks())? {
        Verdict::Pass(checked) => Ok(outcome_of_land(cx.land(&workspace, checked, &[])?)),
        other => Ok(Outcome::Cant {
            why: format!("{other:?}"),
        }),
    }
}

impl Story {
    fn world(&self) -> Harness {
        let harness = Harness::new();
        Tracker::new(&mut harness.store())
            .add_unit(
                &NewUnit {
                    title: "fix the greeting",
                    body: "Make the greeting say what it should.",
                    kind: self.kind,
                    ..NewUnit::default()
                },
                harness.clock.now(),
            )
            .unwrap();
        harness.plan((self.first_session)());
        harness.plan(SessionPlan::done("hello, world"));
        harness.os.on_stop(|_| Some(Observed::Absent));
        harness.check_ends(BUILD, vec![RUNNING]);
        harness.check_ends(LINT, vec![RUNNING]);
        ends_the_build_once_its_unit_waits(&harness);
        harness
    }

    fn work(&self, harness: &Harness, clock: &dyn Clock) -> Result<(), lane::Error> {
        let mut store = harness.store();
        lane::work(
            &mut harness.setup_on(&mut store, &harness.worker, clock),
            &Programs::new().with(self.kind, settle_check_and_land),
            Mode::UntilEmpty,
        )
        .map(drop)
    }

    fn play(&self, harness: &Harness, clock: &dyn Clock) -> Result<(), lane::Error> {
        self.work(harness, clock)?;
        if answers_the_open_question(harness) {
            self.work(harness, clock)?;
        }
        Ok(())
    }

    fn ending(&self, harness: &Harness) -> BTreeMap<&'static str, String> {
        let mut starts: BTreeMap<String, usize> = BTreeMap::new();
        for spec in harness.os.starts() {
            *starts.entry(spec.command[0].clone()).or_default() += 1;
        }
        let heard: Vec<usize> = starts_of(harness, "claude")
            .iter()
            .map(|spec| prompt_of(spec).matches(self.hears).count())
            .collect();
        let steps: Vec<String> = support::effects(harness)
            .into_iter()
            .map(|(attempt, _, kind, finished)| {
                let ended = if finished { "" } else { " unfinished" };
                format!("{attempt}:{kind}{ended}")
            })
            .collect();
        let unit_did: Vec<String> = unit_events(harness)
            .into_iter()
            .map(|(_, event)| event)
            .collect();
        let remote = |args: &[&str]| support::git(&harness.origin, args).replace('\n', " ");
        BTreeMap::from([
            ("the unit did", unit_did.join(" ")),
            ("its steps", steps.join(" ")),
            (
                "it waited on",
                column(
                    harness,
                    "SELECT json_extract(input, '$.on') FROM effect WHERE kind = 'wait'",
                ),
            ),
            (
                "questions",
                column(harness, "SELECT title || ' ' || resolution FROM question"),
            ),
            (
                "rows in asked",
                column(harness, "SELECT 'q:' || question FROM asked"),
            ),
            ("commands started", format!("{starts:?}")),
            (
                "jobs of the session",
                column(
                    harness,
                    "SELECT json_extract(spec, '$.command[0]') || ' ' || state FROM job
                     WHERE json_extract(spec, '$.command[0]') IN ('build', 'lint') ORDER BY id",
                ),
            ),
            ("times each session heard", format!("{heard:?}")),
            (
                "commits on the remote",
                remote(&["rev-list", "--count", "main"]),
            ),
            (
                "files on the remote",
                remote(&["ls-tree", "--name-only", "main"]),
            ),
            (
                "the greeting on the remote",
                support::remote_file(harness, GREETING),
            ),
        ])
    }

    fn differences(&self, harness: &Harness) -> Result<(), String> {
        let ending = self.ending(harness);
        let expected: BTreeMap<&str, &str> = self.ends_as.iter().copied().collect();
        let wrong: Vec<String> = ending
            .iter()
            .filter(|(law, found)| expected.get(*law) != Some(&found.as_str()))
            .map(|(law, found)| format!("{law}: {found:?}, not {:?}", expected.get(law)))
            .collect();
        if wrong.is_empty() {
            Ok(())
        } else {
            Err(wrong.join("\n  "))
        }
    }

    fn crashed_at(&self, read: u32) -> (Harness, String) {
        let harness = self.world();
        let crashing = panic_at(&harness, Some(read));
        let crashed = catch_unwind(AssertUnwindSafe(|| self.play(&harness, &crashing)));
        assert!(crashed.is_err(), "clock read {read} did not crash");
        let at = moment(&harness);
        (harness, at)
    }

    fn crashed_and_resumed_at(&self, read: u32) -> (String, Result<(), String>) {
        let (harness, at) = self.crashed_at(read);
        let resumed = match self.play(&harness, &*harness.clock) {
            Ok(()) => self.differences(&harness),
            Err(error) => Err(format!("the resumed run failed: {error}")),
        };
        (at, resumed)
    }

    fn sweep(&self) {
        quiet_crashes();
        let whole = self.world();
        let counting = panic_at(&whole, None);
        self.play(&whole, &counting).unwrap();
        self.differences(&whole).unwrap();
        let every = points_of(&counting);
        let (kept, inside) = match self.crashes_only_in {
            Some(own) => (every.only_in(own), INSIDE_THE_SESSIONS_AND_THE_WAIT),
            None => (every, INSIDE),
        };
        let points = at_every_point(&kept, |read| self.crashed_and_resumed_at(read));
        every_one_resumed(self.kind, &points, inside);
    }
}

fn column(harness: &Harness, query: &str) -> String {
    harness
        .sql()
        .prepare(query)
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .join(", ")
}

fn has_event(sql: &rusqlite::Connection, event: &str) -> bool {
    sql.query_row(
        "SELECT EXISTS (SELECT 1 FROM transition WHERE machine = 'unit' AND subject = ?1 AND event = ?2)",
        rusqlite::params![UNIT.0, event],
        |row| row.get(0),
    )
    .unwrap()
}

fn moment(harness: &Harness) -> String {
    let sql = harness.sql();
    let submitted: bool = sql
        .query_row("SELECT EXISTS (SELECT 1 FROM submission)", [], |row| {
            row.get(0)
        })
        .unwrap();
    let phase = if has_event(&sql, "resume") {
        "after the wait ended"
    } else if has_event(&sql, "suspend") {
        "after the wait began"
    } else if submitted {
        "between the submission and the wait"
    } else {
        BEFORE_THE_SUBMISSION
    };
    let step = interrupted(harness);
    if step.starts_with("after ") || step.starts_with("before ") {
        format!("{phase}: {step}")
    } else {
        format!("{phase}: inside {step}")
    }
}

fn ends_the_build_once_its_unit_waits(harness: &Harness) {
    let os = Arc::downgrade(&harness.os);
    let db = harness.db.clone();
    harness.clock.on_sleep(move |_| {
        let os = os.upgrade().unwrap();
        let build = os.starts().into_iter().find(|spec| spec.command == [BUILD]);
        if let Some(build) = build
            && has_event(&rusqlite::Connection::open(&db).unwrap(), "suspend")
        {
            os.set(&build.name, exited(0));
        }
    });
}

fn answers_the_open_question(harness: &Harness) -> bool {
    let open: bool = harness
        .sql()
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM question WHERE resolution IS NULL)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    if open {
        Tracker::new(&mut harness.store())
            .answer(
                &QuestionRef::Id(QUESTION),
                None,
                "hello, world",
                harness.clock.now(),
            )
            .unwrap();
    }
    open
}

#[test]
fn a_crash_at_every_clock_read_of_a_session_that_asks_the_owner_asks_once_and_lands_once() {
    ASKS_THE_OWNER.sweep();
}

#[test]
fn a_crash_at_every_clock_read_of_a_session_that_waits_on_its_job_starts_it_once_and_lands_once() {
    WAITS_ON_A_JOB.sweep();
}

#[test]
#[should_panic(expected = "no crash between the submission and the wait: inside session")]
fn a_sweep_that_crashes_only_before_the_session_submits_is_refused() {
    quiet_crashes();
    let points: Vec<_> = (0..)
        .map(|read| (read, ASKS_THE_OWNER.crashed_at(read).1))
        .take_while(|(_, at)| at.starts_with(BEFORE_THE_SUBMISSION))
        .map(|(read, at)| (read, (at, Ok(()))))
        .collect();
    every_one_resumed(ASKS_THE_OWNER.kind, &points, INSIDE);
}
