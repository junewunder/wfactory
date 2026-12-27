#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{
    Acting, Claim, Cursor, Error, Grantable, HandOff, LanderTakes, NewQuestion, NewUnit, NewsKind,
    On, Only, Probe, Probes, Probing, QuestionId, QuestionOption, QuestionRef, Run, Runs,
    STACK_LANDER_SEAT, StopTime, Tracker, UnitId, Up, WaitInput, news,
};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_hours(2);

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
}

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
    (dir, store)
}

fn until_empty() -> Up {
    Up {
        lanes: Some(1),
        until_empty: Some(true),
        ..Up::default()
    }
}

fn open(store: &mut Store, up: &Up) -> Run {
    Runs::new(store).up(up, at(0)).unwrap().run
}

fn looks(store: &mut Store, run: &Run, seat: u32, minute: i64) {
    let mut runs = Runs::new(store);
    let look = runs.begin_look(at(minute)).unwrap();
    runs.found_nothing_to_do(run.id, seat, &look).unwrap();
}

fn ends(store: &mut Store, run: &Run, minute: i64) -> Option<Run> {
    Runs::new(store)
        .end_once_out_of_work(run, || at(minute))
        .unwrap()
}

fn add(store: &mut Store, title: &str, labels: &[&str], needs: &[On], minute: i64) -> UnitId {
    let labels: Vec<String> = labels.iter().map(ToString::to_string).collect();
    Tracker::new(store)
        .add_unit(
            &NewUnit {
                title,
                kind: "unit",
                labels: &labels,
                needs,
                ..NewUnit::default()
            },
            at(minute),
        )
        .unwrap()
}

fn claim(store: &mut Store, minute: i64) -> Claim {
    Tracker::new(store)
        .claim("someone", TTL, at(minute))
        .unwrap()
        .unwrap()
}

fn probe(name: &str) -> On {
    On::Probe {
        name: name.to_owned(),
        arg: String::from("v2"),
    }
}

fn asked(store: &mut Store, name: &str, said: Result<Probing, String>, minute: i64) {
    let every = SignedDuration::from_mins(1);
    let probe = Probe::new(name, every, move |_: &str| said.clone());
    let ran = Probes::new(store)
        .run_due(&[probe], &|| at(minute))
        .unwrap();
    assert_eq!(ran.len(), 1, "{ran:?}");
}

fn ask(store: &mut Store, default_after: Option<SignedDuration>) -> QuestionId {
    let options = ["green", "red"].map(|key| QuestionOption {
        key: key.to_owned(),
        label: key.to_owned(),
        changes: format!("the lamp is {key}"),
    });
    Tracker::new(store)
        .add_question(
            &NewQuestion {
                title: "Which colour?",
                options: &options,
                default: Some("green"),
                default_after,
                ..NewQuestion::default()
            },
            at(1),
        )
        .unwrap()
        .id
}

fn on(question: QuestionId) -> On {
    On::Question(QuestionRef::Id(question))
}

fn sql(store: &mut Store, statements: &str) {
    let change = store.change().unwrap();
    change.sql().execute_batch(statements).unwrap();
    change.commit().unwrap();
}

const DRAFT_LEFT: &str = "
    INSERT INTO fence (unit, repo, issue, claim, pull_request, url, at)
      VALUES (1, 'o/r', 7, '0123456789012345678901234567890123456789', 3, 'https://github.test/o/r/pull/3', 0);
    INSERT INTO draft_close (unit, claim, pull_request, url, note, retry_after)
      VALUES (1, '0123456789012345678901234567890123456789', 3, 'https://github.test/o/r/pull/3', 'over', 0);";

const JOB_LEFT: &str = "
    INSERT INTO job (id, name, tag, state, spec, launched_at) VALUES (1, 'suite', 't1.a0.s1', 'running', '{}', 0);";

const JOB_ENDS: &str = "UPDATE job SET state = 'exited', ended_at = 1, ending = '{}' WHERE id = 1";

#[test]
fn a_look_from_before_a_unit_could_be_claimed_does_not_count_for_it() {
    type Prepares = fn(&mut Store);
    type Readies = fn(&mut Store, UnitId);
    let cases: [(&str, Prepares, On, Readies); 4] = [
        ("its time came", |_| (), On::Time(at(40)), |_, _| ()),
        (
            "its probe was met",
            |_| (),
            probe("released"),
            |store, _| {
                let detail = String::from("out");
                asked(store, "released", Ok(Probing::Met { detail }), 40);
            },
        ),
        (
            "its question was answered",
            |store| {
                ask(store, None);
            },
            on(QuestionId(1)),
            |store, _| {
                Tracker::new(store)
                    .answer(
                        &QuestionRef::Id(QuestionId(1)),
                        Some("red"),
                        "red fits",
                        at(40),
                    )
                    .unwrap();
            },
        ),
        (
            "its need was removed",
            |_| (),
            probe("owner-says"),
            |store, unit| {
                Tracker::new(store)
                    .unneed(unit, &probe("owner-says"), at(40))
                    .unwrap();
            },
        ),
    ];
    for (why, prepares, need, readies) in cases {
        let (_dir, mut store) = store();
        let run = open(&mut store, &until_empty());
        prepares(&mut store);
        let unit = add(&mut store, "ready later", &[], &[need], 2);
        looks(&mut store, &run, 1, 30);
        readies(&mut store, unit);
        assert_eq!(ends(&mut store, &run, 41), None, "{why}");
        looks(&mut store, &run, 1, 42);
        assert!(
            ends(&mut store, &run, 43).is_some(),
            "{why}, and a lane then passed it over"
        );
    }
}

#[test]
fn a_look_from_before_a_draft_was_closed_or_a_left_job_ended_does_not_count_for_its_unit() {
    for (left, over) in [
        (DRAFT_LEFT, "DELETE FROM draft_close"),
        (JOB_LEFT, JOB_ENDS),
    ] {
        let (_dir, mut store) = store();
        let run = open(&mut store, &until_empty());
        add(&mut store, "tried before", &[], &[], 2);
        sql(&mut store, left);
        looks(&mut store, &run, 1, 30);
        assert_eq!(ends(&mut store, &run, 31), None, "{left}");
        sql(&mut store, over);
        assert_eq!(ends(&mut store, &run, 41), None, "{over}");
        looks(&mut store, &run, 1, 42);
        assert!(ends(&mut store, &run, 43).is_some(), "{over}");
    }
}

fn waits_on_a_probe(store: &mut Store, name: &str) -> UnitId {
    let id = add(store, "waits for its merge", &[], &[], 1);
    let attempt = claim(store, 1).attempt;
    let input = WaitInput {
        on: vec![probe(name)],
        wake_on_stalled: false,
        give_up_after: None,
    };
    let input = serde_json::to_string(&input).unwrap();
    let change = store.change().unwrap();
    change
        .sql()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 0, ?3, ?4, 0)",
            (id.0, attempt, tracker::WAIT_STEP, input),
        )
        .unwrap();
    change.commit().unwrap();
    Tracker::new(store)
        .suspend(id, attempt, "waits", at(2))
        .unwrap();
    id
}

#[test]
fn a_wait_on_a_probe_holds_the_run_until_it_says_only_a_person_is_missing() {
    let why = || String::from("somebody has to look");
    let not_told = || Err(String::from("no answer"));
    holds_the_run_after_each(
        "merges",
        &[
            (None, true),
            (Some(Ok(Probing::NotYet { why: why() })), true),
            (Some(Ok(Probing::NeedsAPerson { why: why() })), false),
            (Some(not_told()), false),
            (Some(Ok(Probing::NotYet { why: why() })), true),
            (Some(not_told()), true),
        ],
    );
}

#[test]
fn a_queued_unit_that_needs_a_probe_only_a_person_can_move_does_not_hold_the_run() {
    let why = || String::from("somebody has to look");
    for (said, holds) in [
        (Probing::NotYet { why: why() }, true),
        (Probing::NeedsAPerson { why: why() }, false),
    ] {
        let (_dir, mut store) = store();
        let run = open(&mut store, &until_empty());
        add(&mut store, "needs it", &[], &[probe("released")], 1);
        asked(&mut store, "released", Ok(said), 2);
        looks(&mut store, &run, 1, 30);
        assert_eq!(ends(&mut store, &run, 30).is_none(), holds);
    }
}

#[test]
fn a_wait_on_an_owner_probe_holds_the_run_until_it_says_only_the_owner_is_missing() {
    let why = || String::from("a check runs");
    let not_told = || Err(String::from("no answer"));
    holds_the_run_after_each(
        "owner-merges",
        &[
            (None, true),
            (Some(not_told()), true),
            (Some(Ok(Probing::GoesOn { why: why() })), true),
            (Some(not_told()), true),
            (Some(Ok(Probing::NotYet { why: why() })), false),
            (Some(not_told()), false),
        ],
    );
}

fn holds_the_run_after_each(name: &str, steps: &[(Option<Result<Probing, String>>, bool)]) {
    let (_dir, mut store) = store();
    let run = open(&mut store, &until_empty());
    let id = waits_on_a_probe(&mut store, name);
    for (minute, (said, holds)) in (30..).step_by(5).zip(steps) {
        let holds = *holds;
        if let Some(said) = said.clone() {
            asked(&mut store, name, said, minute);
        }
        let waiting = Tracker::new(&mut store).wait_of(id, at(minute)).unwrap();
        let shown_as_the_owners = waiting.unwrap().only_the_operator_moves().is_some();
        looks(&mut store, &run, 1, minute);
        let ended = ends(&mut store, &run, minute);
        assert_eq!(ended.is_none(), holds, "at {minute}, {said:?}");
        assert!(holds || shown_as_the_owners, "{said:?}");
        if matches!(said, Some(Ok(Probing::GoesOn { .. }))) {
            assert!(!shown_as_the_owners);
        }
        Runs::new(&mut store)
            .up(&Up::default(), at(minute))
            .unwrap();
    }
}

#[test]
fn a_unit_put_back_on_a_broken_base_waits_to_land_and_holds_the_run() {
    let (_dir, mut store) = store();
    let run = open(&mut store, &until_empty());
    let id = add(&mut store, "waits to land", &[], &[], 1);
    let attempt = claim(&mut store, 1).attempt;
    let mut tracker = Tracker::new(&mut store);
    let work = HandOff {
        commit: String::from("c1"),
        base: String::from("t0"),
        checked: serde_json::json!({}),
        checks: serde_json::json!([]),
        scope: None,
    };
    let (_, candidate) = tracker.hand_off(id, attempt, &work, at(2)).unwrap();
    let taken = tracker.take(at(3), Some("t1"), &LanderTakes::Every);
    assert!(taken.unwrap().is_some());
    tracker
        .put_back_on_broken_base(id, candidate, "t1", "the branch is broken", at(3))
        .unwrap();
    looks(&mut store, &run, 1, 30);
    assert_eq!(ends(&mut store, &run, 30), None);
}

#[test]
fn a_run_ends_once_a_look_five_minutes_after_the_last_change_found_nothing() {
    let (_dir, mut store) = store();
    let run = open(&mut store, &until_empty());
    assert_eq!(ends(&mut store, &run, 60), None, "no lane has looked");
    looks(&mut store, &run, 1, 4);
    assert_eq!(ends(&mut store, &run, 60), None, "looked too early");
    looks(&mut store, &run, 1, 5);
    let added = add(&mut store, "came late", &[], &[], 6);
    assert_eq!(ends(&mut store, &run, 60), None, "a unit came since");
    Tracker::new(&mut store)
        .drop_unit(added, "not wanted", at(10))
        .unwrap();
    looks(&mut store, &run, 1, 14);
    assert_eq!(ends(&mut store, &run, 60), None, "a unit moved since");
    looks(&mut store, &run, 1, 15);
    let ended = ends(&mut store, &run, 16).unwrap();
    assert_eq!(
        (ended.until, ended.out_of_work_at, ended.ended_at),
        (Some(at(16)), Some(at(16)), None)
    );
    assert_eq!(ends(&mut store, &ended, 17), None, "it ends once");
}

#[test]
fn a_run_not_told_to_or_past_its_stop_time_never_runs_out_of_work() {
    for up in [
        Up {
            until_empty: None,
            ..until_empty()
        },
        Up {
            until: StopTime::At(at(10)),
            ..until_empty()
        },
    ] {
        let (_dir, mut store) = store();
        let run = open(&mut store, &up);
        looks(&mut store, &run, 1, 20);
        assert_eq!(ends(&mut store, &run, 20), None, "{up:?}");
        assert_eq!(Runs::new(&mut store).get(run.id).unwrap(), run);
    }
}

#[test]
fn every_group_of_lanes_that_takes_other_work_has_to_look_and_the_stack_lander_too() {
    let (_dir, mut store) = store();
    let kinds = ["issues", "issues", "docs"].map(String::from).to_vec();
    let run = open(
        &mut store,
        &Up {
            lanes: Some(3),
            kinds: Some(kinds),
            stack_lander: Some(true),
            ..until_empty()
        },
    );
    looks(&mut store, &run, 2, 10);
    assert_eq!(ends(&mut store, &run, 20), None, "docs were not looked at");
    looks(&mut store, &run, 3, 10);
    assert_eq!(ends(&mut store, &run, 20), None, "a stack may wait to land");
    looks(&mut store, &run, STACK_LANDER_SEAT, 10);
    assert!(
        ends(&mut store, &run, 20).is_some(),
        "lanes 1 and 2 look alike"
    );
}

#[test]
fn work_that_goes_on_or_will_be_claimed_without_the_owner_holds_the_run() {
    let holds = |prepare: &dyn Fn(&mut Store)| {
        let (_dir, mut store) = store();
        let run = open(
            &mut store,
            &Up {
                only: Only::Labels(vec![String::from("docs")]),
                ..until_empty()
            },
        );
        prepare(&mut store);
        looks(&mut store, &run, 1, 30);
        ends(&mut store, &run, 30).is_none()
    };
    let claimed = |store: &mut Store, labels: &[&str]| {
        add(store, "worked on", labels, &[], 1);
        Tracker::new(store)
            .claim("someone", TTL, at(1))
            .unwrap()
            .unwrap()
    };
    let later = || [On::Time(at(600))];
    assert!(!holds(&|_| ()), "nothing at all");
    assert!(holds(&|store| {
        claimed(store, &["docs"]);
    }));
    assert!(
        holds(&|store| {
            add(store, "waits for a time", &["docs"], &later(), 2);
        }),
        "a queued unit whose time comes by itself"
    );
    let by_itself = Some(SignedDuration::from_hours(1));
    let needs_a_question_and = |default_after, others: &[On]| {
        holds(&|store| {
            let question = on(ask(store, default_after));
            let needs = [&[question], others].concat();
            add(store, "needs an answer", &["docs"], &needs, 2);
        })
    };
    assert!(
        needs_a_question_and(by_itself, &[]),
        "its question takes its default by itself"
    );
    assert!(needs_a_question_and(by_itself, &later()));
    assert!(!needs_a_question_and(None, &[]), "only the owner answers");
    assert!(!needs_a_question_and(None, &later()));
    assert!(
        !needs_a_question_and(by_itself, &[probe("owner-says")]),
        "it needs the owner too"
    );
    assert!(
        !holds(&|store| {
            add(store, "waits for a time", &["api"], &later(), 2);
        }),
        "no lane of the run takes it"
    );
    assert!(
        !holds(&|store| {
            let claim = claimed(store, &["docs"]);
            Tracker::new(store)
                .escalate(claim.unit.id, claim.attempt, "which one?", at(2))
                .unwrap();
            add(store, "after it", &["docs"], &[On::Unit(claim.unit.id)], 2);
        }),
        "a stuck unit and one that needs it wait on the owner"
    );
}

#[test]
fn news_says_the_run_ran_out_of_work_and_names_every_unit_left_to_the_owner() {
    let (_dir, mut store) = store();
    let run = open(
        &mut store,
        &Up {
            only: Only::Labels(vec![String::from("docs")]),
            ..until_empty()
        },
    );
    let stuck = add(&mut store, "pick a name", &["docs"], &[], 1);
    let claim = Tracker::new(&mut store)
        .claim("lane-1", TTL, at(1))
        .unwrap()
        .unwrap();
    Tracker::new(&mut store)
        .escalate(stuck, claim.attempt, "which name?\nmore of it", at(2))
        .unwrap();
    let needs = add(&mut store, "use the name", &["docs"], &[On::Unit(stuck)], 2);
    let other = add(&mut store, "change the api", &["api"], &[], 2);
    looks(&mut store, &run, 1, 7);
    let ended = ends(&mut store, &run, 7).unwrap();
    assert!(Runs::new(&mut store).close(&ended, || at(8)).unwrap());
    let says: Vec<String> = news(store.sql().unwrap(), Cursor::START, at(9), "no limit")
        .unwrap()
        .items
        .into_iter()
        .filter(|item| item.kind == NewsKind::RunEnded)
        .map(|item| item.says)
        .collect();
    let [says] = says.as_slice() else {
        panic!("{says:?}");
    };
    let starts = format!(
        "run {} ran out of work and ended. It left 0 ready to land, 1 stuck, 2 queued and 0 waiting. Not waiting, but left for you: \"pick a name\" (unit {stuck}) is stuck: which name?; \"use the name\" (unit {needs}) is queued and needs ",
        run.id
    );
    assert!(says.starts_with(&starts), "{says}");
    let ends =
        format!("; \"change the api\" (unit {other}) is queued, and no lane of the run takes it");
    assert!(says.ends_with(&ends), "{says}");
}

#[test]
fn news_says_what_holds_a_queued_unit_that_needs_nothing_more() {
    for (label, left, says) in [
        (
            "api",
            DRAFT_LEFT,
            "is queued, and wf still closes the draft pull request of its earlier attempt, https://github.test/o/r/pull/3",
        ),
        (
            "api",
            JOB_LEFT,
            "is queued, and a job of its earlier attempt still runs",
        ),
        (
            "docs",
            "",
            "is queued, and no lane claimed it before the run ended",
        ),
    ] {
        let (_dir, mut store) = store();
        let run = open(
            &mut store,
            &Up {
                only: Only::Labels(vec![String::from("docs")]),
                ..until_empty()
            },
        );
        add(&mut store, "tried before", &[label], &[], 1);
        sql(&mut store, left);
        looks(&mut store, &run, 1, 7);
        let ended = ends(&mut store, &run, 7).unwrap();
        assert!(Runs::new(&mut store).close(&ended, || at(8)).unwrap());
        let told = news(store.sql().unwrap(), Cursor::START, at(9), "no limit").unwrap();
        let ending = format!("left for you: \"tried before\" (unit 1) {says}");
        assert!(
            told.items.iter().any(|item| item.says.ends_with(&ending)),
            "{told:?}"
        );
    }
}

#[test]
fn a_run_keeps_the_option_until_told_otherwise_and_up_brings_one_out_of_work_back() {
    let (_dir, mut store) = store();
    let run = open(&mut store, &until_empty());
    assert!(run.until_empty);
    looks(&mut store, &run, 1, 5);
    assert!(ends(&mut store, &run, 5).is_some());
    let back = Runs::new(&mut store).up(&Up::default(), at(6)).unwrap().run;
    assert_eq!(
        (back.until_empty, back.until, back.out_of_work_at),
        (true, None, None)
    );
    assert_eq!(ends(&mut store, &back, 7), None, "the look came before up");
    let off = Up {
        until_empty: Some(false),
        ..Up::default()
    };
    let overseer = Acting::new("overseer-1", "more work may come").unwrap();
    let refused = Runs::new(&mut store)
        .acting(&overseer)
        .up(&off, at(8))
        .unwrap_err();
    assert!(
        matches!(&refused, Error::NotGranted(refused) if refused.missing == [Grantable::LaterStop]),
        "{refused}"
    );
    let told = Runs::new(&mut store).up(&off, at(9)).unwrap().run;
    assert!(!told.until_empty);
    looks(&mut store, &told, 1, 60);
    assert_eq!(ends(&mut store, &told, 60), None);
}
