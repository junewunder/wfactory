#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use machines::unit::State;
use store::Store;
use tracker::{Asking, Error, NewQuestion, NewUnit, On, QuestionRef, Tracker, UnitId, Wait};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_secs(60);

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

struct Db {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
}

impl Db {
    fn new() -> Db {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        Db { _dir: dir, path }
    }

    fn store(&self) -> Store {
        Store::open(&self.path, Uuid::from_u128(1)).unwrap()
    }
}

fn add(tracker: &mut Tracker<'_>, title: &str, needs: &[On]) -> UnitId {
    tracker
        .add_unit(
            &NewUnit {
                title,
                body: "",
                kind: "unit",
                needs,
                starts_from: None,
                ..NewUnit::default()
            },
            at(0),
        )
        .unwrap()
}

fn claim(tracker: &mut Tracker<'_>) -> Result<UnitId, Wait> {
    tracker
        .claim("lane", TTL, at(1))
        .unwrap()
        .map(|claim| claim.unit.id)
}

fn question(name: &str) -> On {
    On::Question(QuestionRef::Name(name.to_owned()))
}

fn ask(tracker: &mut Tracker<'_>, name: &str, title: &str) {
    tracker
        .add_question(
            &NewQuestion {
                title,
                name: Some(name),
                ..NewQuestion::default()
            },
            at(0),
        )
        .unwrap();
}

fn blocked(in_flight: u32) -> Wait {
    Wait::Blocked {
        in_flight,
        open_questions: Vec::new(),
    }
}

#[test]
fn a_later_unit_without_needs_is_claimed_past_an_earlier_one_that_waits_on_a_unit() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let first = add(&mut tracker, "fold the copies", &[]);
    let waiting = add(&mut tracker, "use the folded copies", &[On::Unit(first)]);
    let free = add(&mut tracker, "rename the module", &[]);
    assert_eq!(claim(&mut tracker), Ok(first));
    assert_eq!(claim(&mut tracker), Ok(free));
    assert_eq!(
        claim(&mut tracker),
        Err(blocked(2)),
        "the blocked unit waits while its need is worked"
    );
    tracker.finish(free, 1, "", at(2)).unwrap();
    assert_eq!(claim(&mut tracker), Err(blocked(1)));
    tracker.finish(first, 1, "", at(2)).unwrap();
    assert_eq!(claim(&mut tracker), Ok(waiting));
}

#[test]
fn a_unit_needing_one_that_waits_for_a_merge_points_to_someone_who_may_merge() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let needed = add(&mut tracker, "add the API", &[]);
    add(&mut tracker, "use the API", &[On::Unit(needed)]);
    assert_eq!(claim(&mut tracker), Ok(needed));
    let input = tracker::WaitInput {
        on: vec![On::Probe {
            name: tracker::OWNER_PR_PROBE.to_owned(),
            arg: String::from("team/project#1"),
        }],
        wake_on_stalled: false,
        give_up_after: None,
    };
    let change = store.change().unwrap();
    change.sql().execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, 0, ?2, ?3, ?4)",
        (needed.0, tracker::WAIT_STEP, serde_json::to_string(&input).unwrap(), at(1).as_millisecond()),
    ).unwrap();
    change.commit().unwrap();
    let mut tracker = Tracker::new(&mut store);
    tracker
        .suspend(needed, 1, "waiting for a merge", at(1))
        .unwrap();
    let wait = claim(&mut tracker).unwrap_err();
    assert_eq!(wait, blocked(0));
    assert!(
        wait.to_string().contains(
            "only a person can meet now: requeue, unpark or add the unit it needs, or ask someone who may merge to land that unit's pull request"
        ),
        "{wait}"
    );
}

#[test]
fn work_that_can_finish_on_its_own_needs_no_person_to_act() {
    let wait = Wait::Waiting {
        moving: 2,
        on_the_owner: Vec::new(),
        on_others: Vec::new(),
        unconfirmed: Vec::new(),
    };
    assert!(wait.to_string().contains("without a person"), "{wait}");
}

#[test]
fn a_unit_waiting_on_a_question_is_claimable_the_moment_it_is_answered_and_the_wait_names_it() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    ask(&mut tracker, "api-review", "The owner reviewed the API");
    let blocked_unit = add(&mut tracker, "publish the API", &[question("api-review")]);
    let wait = claim(&mut tracker).unwrap_err();
    assert_eq!(
        wait,
        Wait::Blocked {
            in_flight: 0,
            open_questions: vec![Asking {
                question: QuestionRef::Name(String::from("api-review")),
                title: String::from("The owner reviewed the API"),
                asked_of_other: None,
            }],
        }
    );
    assert!(
        wait.to_string().contains(
            "only a person can meet now: answer or withdraw \"The owner reviewed the API\" (q:api-review)"
        ),
        "{wait}"
    );
    assert_eq!(tracker.questions().unwrap()[0].waiting, 1);
    let settled = tracker
        .answer(
            &QuestionRef::Name(String::from("api-review")),
            None,
            "read it, it is fine",
            at(3),
        )
        .unwrap();
    assert_eq!(
        settled.question.resolution_text().as_deref(),
        Some(format!("answered at {}: read it, it is fine", at(3)).as_str())
    );
    assert_eq!(settled.question.waiting, 0);
    assert_eq!(
        settled
            .released
            .iter()
            .map(|unit| unit.id)
            .collect::<Vec<_>>(),
        vec![blocked_unit]
    );
    assert_eq!(claim(&mut tracker), Ok(blocked_unit));
}

#[test]
fn a_blocked_queue_keeps_questions_for_you_apart_from_those_for_others() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    ask(&mut tracker, "release", "Publish now?");
    ask(&mut tracker, "review", "Review done?");
    add(
        &mut tracker,
        "publish",
        &[question("review"), question("release")],
    );
    for question in tracker.questions().unwrap() {
        let recipient = if question.name.as_deref() == Some("review") {
            "reviewer"
        } else {
            "operator"
        };
        tracker::record_question_recipient(&mut store, question.id, recipient, "operator", at(1))
            .unwrap();
    }
    let wait = claim(&mut Tracker::new(&mut store)).unwrap_err();
    assert!(
        wait.waits_on_others() && !wait.only_the_owner_ends_it(),
        "{wait}"
    );
    let said = wait.to_string();
    let (mine, theirs) = said.split_once("waits on others: reviewer").unwrap();
    assert!(
        mine.contains("waits on you") && mine.contains("q:release") && !mine.contains("q:review"),
        "{said}"
    );
    assert!(
        theirs.contains("q:review") && !theirs.contains("q:release"),
        "{said}"
    );
}

#[test]
fn a_need_on_a_dropped_unit_is_kept_and_shown_but_never_met() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let needed = add(&mut tracker, "Fold parameter copies", &[]);
    let waiting = add(&mut tracker, "Use the folded copies", &[On::Unit(needed)]);
    tracker.drop_unit(needed, "not worth it", at(1)).unwrap();
    assert_eq!(claim(&mut tracker), Err(blocked(0)));
    let needs = tracker.needs(waiting, at(1)).unwrap();
    assert_eq!(needs.len(), 1);
    assert!(!needs[0].met);
    assert_eq!(
        needs[0].on.to_string(),
        "\"Fold parameter copies\" (unit 1, dropped)"
    );
    tracker.unneed(waiting, &On::Unit(needed), at(1)).unwrap();
    assert_eq!(claim(&mut tracker), Ok(waiting));
}

#[test]
fn needs_added_later_and_taken_away_change_what_can_be_claimed() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    ask(&mut tracker, "go", "Go ahead");
    let a = add(&mut tracker, "a", &[]);
    let b = add(&mut tracker, "b", &[]);
    let needs = tracker.need(a, &question("go"), at(1)).unwrap();
    assert_eq!(needs[0].on.to_string(), "\"Go ahead\" (q:go, open)");
    tracker.need(a, &On::Unit(b), at(1)).unwrap();
    assert_eq!(tracker.needs(a, at(1)).unwrap().len(), 2);
    assert_eq!(tracker.all_needs(at(1)).unwrap().len(), 2);
    assert_eq!(claim(&mut tracker), Ok(b));
    tracker.unneed(a, &question("go"), at(1)).unwrap();
    assert_eq!(claim(&mut tracker), Err(blocked(1)));
    assert!(matches!(
        tracker.unneed(a, &question("go"), at(1)),
        Err(Error::NoSuchNeed { .. })
    ));
}

#[test]
fn a_need_on_nothing_on_itself_twice_or_closing_a_loop_is_refused_by_name() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let a = add(&mut tracker, "first", &[]);
    let b = add(&mut tracker, "second", &[On::Unit(a)]);
    let c = add(&mut tracker, "third", &[On::Unit(b)]);
    let refused = |result: Result<_, Error>| result.unwrap_err().to_string();
    assert_eq!(
        refused(tracker.need(a, &On::Unit(UnitId(99)), at(1))),
        "unit 99: no such unit"
    );
    assert_eq!(
        refused(tracker.need(UnitId(99), &On::Unit(a), at(1))),
        "unit 99: no such unit"
    );
    assert_eq!(
        refused(tracker.need(a, &question("nowhere"), at(1))),
        "no question q:nowhere: `tracker question list` shows the questions and `tracker question add` adds one"
    );
    assert_eq!(
        refused(tracker.need(a, &On::Unit(a), at(1))),
        "unit 1 \"first\" cannot need itself"
    );
    assert_eq!(
        refused(tracker.need(c, &On::Unit(b), at(1))),
        "unit 3 already needs unit 2"
    );
    assert_eq!(
        refused(tracker.need(a, &On::Unit(c), at(1))),
        "unit 1 \"first\" cannot need unit 3 \"third\": unit 3 already needs, waits on or filed unit 1, directly or through other units, so neither could ever start"
    );
    assert_eq!(
        refused(tracker.need(b, &On::Unit(c), at(1))),
        "unit 2 \"second\" cannot need unit 3 \"third\": unit 3 already needs, waits on or filed unit 2, directly or through other units, so neither could ever start"
    );
    let before = tracker.list(None).unwrap().len();
    assert!(
        tracker
            .add_unit(
                &NewUnit {
                    title: "fourth",
                    body: "",
                    kind: "unit",
                    needs: &[On::Unit(a), On::Unit(UnitId(42))],
                    starts_from: None,
                    ..NewUnit::default()
                },
                at(0),
            )
            .is_err()
    );
    assert_eq!(
        tracker.list(None).unwrap().len(),
        before,
        "a unit whose need is refused is not added"
    );
}

#[test]
fn a_need_is_written_as_a_unit_id_or_a_question_by_name_or_id() {
    assert_eq!("4".parse::<On>(), Ok(On::Unit(UnitId(4))));
    assert_eq!("q:api-review".parse::<On>(), Ok(question("api-review")));
    assert_eq!(
        "q:7".parse::<On>(),
        Ok(On::Question(QuestionRef::Id(tracker::QuestionId(7))))
    );
    assert!(
        "q:Api"
            .parse::<On>()
            .unwrap_err()
            .contains("lowercase letters, digits and dashes")
    );
    for refused in ["q:-3", "q:+3", "q:-x", "q:"] {
        assert!(
            refused.parse::<On>().is_err(),
            "{refused} is neither an id nor a name"
        );
    }
    assert_eq!(
        "gate:api-review".parse::<On>().unwrap_err(),
        "gates are questions now: write q:api-review for the gate api-review"
    );
    assert!(
        "soon"
            .parse::<On>()
            .unwrap_err()
            .contains("neither a unit id")
    );
}

#[test]
fn a_unit_needed_by_a_queued_one_is_listed_by_state() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let a = add(&mut tracker, "a", &[]);
    add(&mut tracker, "b", &[On::Unit(a)]);
    assert_eq!(claim(&mut tracker), Ok(a));
    let needs = tracker.all_needs(at(1)).unwrap();
    assert!(matches!(
        &needs[0].on,
        tracker::Needed::Unit {
            state: State::Claimed,
            ..
        }
    ));
}

#[test]
fn a_need_on_a_job_is_refused_because_only_the_unit_that_started_it_waits_on_it() {
    assert_eq!("job:4".parse::<On>(), Ok(On::Job(jobs::JobId(4))));
    assert!("job:x".parse::<On>().unwrap_err().contains("job:N"));
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let a = add(&mut tracker, "first", &[]);
    let said = "unit 1 \"first\" cannot need job:4: a job is waited on mid-run by the unit that started it, with cx.wait_on";
    assert_eq!(
        tracker
            .need(a, &On::Job(jobs::JobId(4)), at(1))
            .unwrap_err()
            .to_string(),
        said
    );
    let refused = tracker.add_unit(
        &NewUnit {
            title: "second",
            kind: "unit",
            needs: &[On::Job(jobs::JobId(4))],
            ..NewUnit::default()
        },
        at(1),
    );
    assert!(
        refused
            .unwrap_err()
            .to_string()
            .contains("a job is waited on mid-run by the unit that started it"),
    );
    assert_eq!(tracker.list(None).unwrap().len(), 1);
}
