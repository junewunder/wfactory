#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use machines::task::State;
use store::Store;
use tracker::{Error, NewTask, On, TaskId, Tracker, Wait};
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

fn add(tracker: &mut Tracker<'_>, title: &str, needs: &[On]) -> TaskId {
    tracker
        .add_task(
            &NewTask {
                title,
                body: "",
                kind: "task",
                needs,
                starts_from: None,
                ..NewTask::default()
            },
            at(0),
        )
        .unwrap()
}

fn claim(tracker: &mut Tracker<'_>) -> Result<TaskId, Wait> {
    tracker
        .claim("lane", TTL, at(1))
        .unwrap()
        .map(|claim| claim.task.id)
}

fn gate(name: &str) -> On {
    On::Gate(name.to_owned())
}

#[test]
fn a_later_task_without_needs_is_claimed_past_an_earlier_one_that_waits_on_a_task() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let first = add(&mut tracker, "fold the copies", &[]);
    let blocked = add(&mut tracker, "use the folded copies", &[On::Task(first)]);
    let free = add(&mut tracker, "rename the module", &[]);
    assert_eq!(claim(&mut tracker), Ok(first));
    assert_eq!(claim(&mut tracker), Ok(free));
    assert_eq!(
        claim(&mut tracker),
        Err(Wait::Blocked { in_flight: 2 }),
        "the blocked task waits while its need is worked"
    );
    tracker.finish(free, 1, "", at(2)).unwrap();
    assert_eq!(claim(&mut tracker), Err(Wait::Blocked { in_flight: 1 }));
    tracker.finish(first, 1, "", at(2)).unwrap();
    assert_eq!(claim(&mut tracker), Ok(blocked));
}

#[test]
fn a_task_waiting_on_a_gate_is_claimable_the_moment_the_gate_is_passed() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    tracker
        .add_gate("api-review", "The owner reviewed the API", at(0))
        .unwrap();
    let blocked = add(&mut tracker, "publish the API", &[gate("api-review")]);
    let wait = claim(&mut tracker).unwrap_err();
    assert_eq!(wait, Wait::Blocked { in_flight: 0 });
    assert!(wait.to_string().contains("only the owner"), "{wait}");
    assert_eq!(tracker.gates().unwrap()[0].waiting, 1);
    let passed = tracker
        .pass_gate("api-review", "read it, it is fine", at(3))
        .unwrap();
    assert_eq!(
        passed.passed.map(|passed| (passed.at, passed.note)),
        Some((at(3), String::from("read it, it is fine")))
    );
    assert_eq!(passed.waiting, 0);
    assert_eq!(claim(&mut tracker), Ok(blocked));
}

#[test]
fn a_need_on_a_dropped_task_is_kept_and_shown_but_never_met() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let needed = add(&mut tracker, "Fold parameter copies", &[]);
    let waiting = add(&mut tracker, "Use the folded copies", &[On::Task(needed)]);
    tracker.drop_task(needed, "not worth it", at(1)).unwrap();
    assert_eq!(claim(&mut tracker), Err(Wait::Blocked { in_flight: 0 }));
    let needs = tracker.needs(waiting).unwrap();
    assert_eq!(needs.len(), 1);
    assert!(!needs[0].met);
    assert_eq!(
        needs[0].on.to_string(),
        "\"Fold parameter copies\" (task 1, dropped)"
    );
    tracker.unneed(waiting, &On::Task(needed)).unwrap();
    assert_eq!(claim(&mut tracker), Ok(waiting));
}

#[test]
fn needs_added_later_and_taken_away_change_what_can_be_claimed() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    tracker.add_gate("go", "Go ahead", at(0)).unwrap();
    let a = add(&mut tracker, "a", &[]);
    let b = add(&mut tracker, "b", &[]);
    let needs = tracker.need(a, &gate("go")).unwrap();
    assert_eq!(
        needs[0].on.to_string(),
        "\"Go ahead\" (gate:go, not passed)"
    );
    tracker.need(a, &On::Task(b)).unwrap();
    assert_eq!(tracker.needs(a).unwrap().len(), 2);
    assert_eq!(tracker.all_needs().unwrap().len(), 2);
    assert_eq!(claim(&mut tracker), Ok(b));
    tracker.unneed(a, &gate("go")).unwrap();
    assert_eq!(claim(&mut tracker), Err(Wait::Blocked { in_flight: 1 }));
    assert!(matches!(
        tracker.unneed(a, &gate("go")),
        Err(Error::NoSuchNeed { .. })
    ));
}

#[test]
fn a_need_on_nothing_on_itself_twice_or_closing_a_loop_is_refused_by_name() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let a = add(&mut tracker, "first", &[]);
    let b = add(&mut tracker, "second", &[On::Task(a)]);
    let c = add(&mut tracker, "third", &[On::Task(b)]);
    let refused = |result: Result<_, Error>| result.unwrap_err().to_string();
    assert_eq!(
        refused(tracker.need(a, &On::Task(TaskId(99)))),
        "task 99: no such task"
    );
    assert_eq!(
        refused(tracker.need(TaskId(99), &On::Task(a))),
        "task 99: no such task"
    );
    assert_eq!(
        refused(tracker.need(a, &gate("nowhere"))),
        "no gate named nowhere: `tracker gate list` shows the gates and `tracker gate add` adds one"
    );
    assert_eq!(
        refused(tracker.need(a, &On::Task(a))),
        "task 1 \"first\" cannot need itself"
    );
    assert_eq!(
        refused(tracker.need(c, &On::Task(b))),
        "task 3 already needs task 2"
    );
    assert_eq!(
        refused(tracker.need(a, &On::Task(c))),
        "task 1 \"first\" cannot need task 3 \"third\": task 3 already needs task 1, directly or through other tasks, so neither could ever start"
    );
    assert_eq!(
        refused(tracker.need(b, &On::Task(c))),
        "task 2 \"second\" cannot need task 3 \"third\": task 3 already needs task 2, directly or through other tasks, so neither could ever start"
    );
    let before = tracker.list(None).unwrap().len();
    assert!(
        tracker
            .add_task(
                &NewTask {
                    title: "fourth",
                    body: "",
                    kind: "task",
                    needs: &[On::Task(a), On::Task(TaskId(42))],
                    starts_from: None,
                    ..NewTask::default()
                },
                at(0),
            )
            .is_err()
    );
    assert_eq!(
        tracker.list(None).unwrap().len(),
        before,
        "a task whose need is refused is not added"
    );
}

#[test]
fn a_gate_has_a_plain_name_and_is_passed_once_with_a_note() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let refused = |result: Result<_, Error>| result.unwrap_err().to_string();
    assert_eq!(
        refused(tracker.add_gate("API Review", "x", at(0))),
        "\"API Review\" is not a gate name: a gate name is lowercase letters, digits and dashes, such as api-review"
    );
    assert!(matches!(
        tracker.add_gate("ok", "", at(0)),
        Err(Error::EmptyGateTitle)
    ));
    tracker.add_gate("ok", "Fine to go", at(0)).unwrap();
    assert!(matches!(
        tracker.add_gate("ok", "Again", at(0)),
        Err(Error::GateExists(_))
    ));
    assert!(matches!(
        tracker.pass_gate("ok", "", at(1)),
        Err(Error::EmptyPassNote)
    ));
    assert!(matches!(
        tracker.pass_gate("nope", "why", at(1)),
        Err(Error::NoSuchGate(_))
    ));
    tracker.pass_gate("ok", "looked at it", at(1)).unwrap();
    let again = refused(tracker.pass_gate("ok", "twice", at(2)));
    assert!(
        again.starts_with("gate ok was passed at") && again.contains("looked at it"),
        "{again}"
    );
    let gates = tracker.gates().unwrap();
    assert_eq!(
        gates[0].passed.as_ref().map(|passed| passed.note.as_str()),
        Some("looked at it")
    );
}

#[test]
fn a_need_is_written_as_a_task_id_or_gate_and_a_name() {
    assert_eq!("4".parse::<On>(), Ok(On::Task(TaskId(4))));
    assert_eq!("gate:api-review".parse::<On>(), Ok(gate("api-review")));
    assert!(
        "gate:Api"
            .parse::<On>()
            .unwrap_err()
            .contains("lowercase letters, digits and dashes")
    );
    assert!(
        "soon"
            .parse::<On>()
            .unwrap_err()
            .contains("neither a task id")
    );
}

#[test]
fn a_task_needed_by_a_queued_one_is_listed_by_state() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let a = add(&mut tracker, "a", &[]);
    add(&mut tracker, "b", &[On::Task(a)]);
    assert_eq!(claim(&mut tracker), Ok(a));
    let needs = tracker.all_needs().unwrap();
    assert!(matches!(
        &needs[0].on,
        tracker::Needed::Task {
            state: State::Claimed,
            ..
        }
    ));
}
