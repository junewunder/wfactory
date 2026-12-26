#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::cell::RefCell;

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, Cx, ReviewAsk, Said, Worker, WorkerChoice};
use os::Observed;
use support::{Harness, SessionPlan, ask, exited};

type Seen = (String, Option<String>, String, bool);

struct LooksWhileItSleeps<'a> {
    harness: &'a Harness,
    seen: RefCell<Vec<Seen>>,
}

impl Clock for LooksWhileItSleeps<'_> {
    fn now(&self) -> Timestamp {
        self.harness.clock.now()
    }

    fn awake(&self) -> SignedDuration {
        self.harness.clock.awake()
    }

    fn sleep(&self, time: SignedDuration) {
        let mut store = self.harness.store();
        let found =
            lane::sessions_in_flight(&mut store, &*self.harness.os, self.harness.clock.now());
        for session in found.unwrap() {
            let latest = self.harness.worker.latest_call(&session.job.spec.output);
            let latest = latest.unwrap();
            let model = session.worker.unwrap().model;
            let seen = (session.step, model, latest.call.input, latest.open);
            self.seen.borrow_mut().push(seen);
        }
        self.harness.clock.sleep(time);
    }
}

struct CountsWhileItSleeps<'a> {
    harness: &'a Harness,
    counted: RefCell<Vec<usize>>,
}

impl Clock for CountsWhileItSleeps<'_> {
    fn now(&self) -> Timestamp {
        self.harness.clock.now()
    }

    fn awake(&self) -> SignedDuration {
        self.harness.clock.awake()
    }

    fn sleep(&self, time: SignedDuration) {
        let mut store = self.harness.store();
        let count = lane::count_sessions_running(&mut store, &*self.harness.os).unwrap();
        self.counted.borrow_mut().push(count);
        self.harness.clock.sleep(time);
    }
}

fn stands_still(plan: SessionPlan, command: &str) -> SessionPlan {
    let call = serde_json::json!({
        "type": "assistant",
        "message": { "content": [
            { "type": "tool_use", "id": "a", "name": "Bash", "input": { "command": command } },
        ] },
    });
    let running = Observed::Running {
        pid: 7,
        memory_in_use: None,
    };
    SessionPlan {
        output: Some(format!("{call}\n")),
        submits: Vec::new(),
        then: vec![running.clone(), running, exited(0)],
        ..plan
    }
}

#[test]
fn a_session_and_a_review_are_in_flight_with_their_worker_and_open_call_while_they_run() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(stands_still(SessionPlan::ends(vec![]), "make"));
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan_review(stands_still(SessionPlan::ends(vec![]), "make test"));
    let clock = LooksWhileItSleeps {
        harness: &harness,
        seen: RefCell::default(),
    };
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.clock = &clock;
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let mut asked = ask("fix it");
    asked.worker = Some(WorkerChoice::model("one"));
    cx.session(&workspace, &asked).unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask("again")).unwrap() else {
        panic!("not done");
    };
    let review = ReviewAsk {
        prompt: String::from("Review it."),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(10),
        worker: Some(WorkerChoice::model("two")),
        asks_what_else: false,
        another_approach: None,
    };
    cx.review(&workspace, &candidate, &review).unwrap();

    let mut seen = clock.seen.into_inner();
    seen.dedup();
    let of = |step: &str, model: &str, input: &str| {
        (
            step.to_owned(),
            Some(model.to_owned()),
            input.to_owned(),
            true,
        )
    };
    assert_eq!(
        seen,
        [
            of("session", "one", "make"),
            of("review", "two", "make test")
        ]
    );
    let after = lane::sessions_in_flight(&mut store, &*harness.os, harness.clock.now());
    assert!(after.unwrap().is_empty());
}

#[test]
fn a_session_counts_while_its_job_runs_and_not_once_it_ended_unrecorded() {
    let running = Observed::Running {
        pid: 7,
        memory_in_use: None,
    };
    for (looks_before_it_ends, count) in [(2, 1), (1, 0)] {
        let harness = Harness::new();
        let claim = harness.claim("fix the greeting");
        let mut then = vec![running.clone(); looks_before_it_ends];
        then.push(exited(0));
        harness.plan(SessionPlan {
            then,
            ..SessionPlan::done("hello, world")
        });
        let clock = CountsWhileItSleeps {
            harness: &harness,
            counted: RefCell::default(),
        };
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.clock = &clock;
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        cx.session(&workspace, &ask("fix it")).unwrap();
        assert_eq!(clock.counted.borrow().first(), Some(&count));
    }
}
