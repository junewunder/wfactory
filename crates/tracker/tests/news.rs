#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use machines::unit::Event;
use serde_json::json;
use store::Store;
use tracker::{
    Above, Acting, BeforeAttempt, Blocker, Cause, Claim, Cursor, Error, HandOff, LanderTakes,
    LandingWatch, NewQuestion, NewUnit, NewsItem, NewsKind, OWNER_ACTOR, On, QuestionRef, Runs,
    StalledLanding, Stands, StuckUnit, Tier, Tracker, Tried, UnitId, Up, WaitGraph, WaitInput,
    WaitsBy, before_attempt, news, news_up_to, stalled_landing, stuck_units,
};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_hours(2);
const USAGE: &str = "the plan's usage limit ended its session";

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

fn add(tracker: &mut Tracker<'_>, title: &str, needs: &[On], second: i64) -> UnitId {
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
            at(second),
        )
        .unwrap()
}

fn claim(tracker: &mut Tracker<'_>, second: i64) -> Claim {
    match tracker.claim("lane-1", TTL, at(second)).unwrap() {
        Ok(claim) => claim,
        Err(wait) => panic!("nothing to claim: {wait}"),
    }
}

fn ask(tracker: &mut Tracker<'_>, name: &str, title: &str, second: i64) -> On {
    tracker
        .add_question(
            &NewQuestion {
                title,
                name: Some(name),
                ..NewQuestion::default()
            },
            at(second),
        )
        .unwrap();
    On::Question(QuestionRef::Name(name.to_owned()))
}

fn wait_in_session(store: &mut Store, claim: &Claim, on: Vec<On>, second: i64) {
    let on = tracker::resolve_wait(store.sql().unwrap(), &on).unwrap();
    let input = serde_json::to_string(&WaitInput {
        on,
        wake_on_stalled: false,
        give_up_after: None,
    })
    .unwrap();
    store
        .sql().unwrap()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 0, 'wait', ?3, ?4)",
            rusqlite::params![claim.unit.id.0, claim.attempt, input, at(second).as_millisecond()],
        )
        .unwrap();
    Tracker::new(store)
        .suspend(claim.unit.id, claim.attempt, "waits", at(second))
        .unwrap();
}

fn ended_effect(
    store: &mut Store,
    unit: UnitId,
    attempt: u32,
    kind: &str,
    input: &str,
    result: &str,
    second: i64,
) {
    let sql = store.sql().unwrap();
    let seq: i64 = sql
        .query_row(
            "SELECT coalesce(max(seq), 0) + 1 FROM effect WHERE unit = ?1 AND attempt = ?2",
            rusqlite::params![unit.0, attempt],
            |row| row.get(0),
        )
        .unwrap();
    sql.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![unit.0, attempt, seq, kind, input, at(second).as_millisecond()],
    )
    .unwrap();
    sql.execute(
        "UPDATE effect SET result = ?1, ended_at = started_at WHERE unit = ?2 AND attempt = ?3 AND seq = ?4",
        rusqlite::params![result, unit.0, attempt, seq],
    )
    .unwrap();
}

fn rebased_onto(store: &mut Store, unit: UnitId, attempt: u32, onto: &str, second: i64) {
    ended_effect(
        store,
        unit,
        attempt,
        "rebase",
        "{}",
        &json!({ "rebase": "onto", "head": "h", "onto": onto, "changed": true }).to_string(),
        second,
    );
    ended_effect(
        store,
        unit,
        attempt,
        "check",
        &json!({ "name": "tests", "commit": onto }).to_string(),
        &json!({ "check": "tests", "verdict": "fail" }).to_string(),
        second,
    );
}

fn hand_off_of(commit: &str) -> HandOff {
    HandOff {
        commit: commit.to_owned(),
        base: String::from("base"),
        checked: json!({ "commit": commit, "checks": ["gate"] }),
        checks: json!([{ "name": "suite" }]),
        scope: None,
    }
}

fn kinds(store: &Store, after: Cursor, second: i64) -> Vec<NewsKind> {
    news(store.sql().unwrap(), after, at(second), USAGE)
        .unwrap()
        .items
        .iter()
        .map(|item| item.kind)
        .collect()
}

#[test]
fn a_stuck_unit_shows_every_unit_waiting_on_it_up_to_the_top() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let stuck = add(&mut tracker, "fix the parser", &[], 0);
    let first = claim(&mut tracker, 1);
    tracker
        .escalate(stuck, first.attempt, "the grammar is ambiguous", at(2))
        .unwrap();
    let needs = add(&mut tracker, "use the parser", &[On::Unit(stuck)], 3);
    let top = add(&mut tracker, "ship the release", &[], 4);
    let waiting = claim(&mut tracker, 5);
    assert_eq!(waiting.unit.id, top);
    wait_in_session(&mut store, &waiting, vec![On::Unit(needs)], 6);
    let found = stuck_units(store.sql().unwrap()).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0].unit, found[0].why.as_str(), found[0].since),
        (stuck, "the grammar is ambiguous", at(2))
    );
    let graph = WaitGraph::read(store.sql().unwrap()).unwrap();
    assert_eq!(
        graph.above(Blocker::Unit(stuck)),
        [Above {
            unit: needs,
            title: String::from("use the parser"),
            by: WaitsBy::Need,
            above: vec![Above {
                unit: top,
                title: String::from("ship the release"),
                by: WaitsBy::Session,
                above: Vec::new(),
            }],
        }]
    );
    assert_eq!(graph.count_above(Blocker::Unit(stuck)), 2);
    assert_eq!(
        Above::lines(&graph.above(Blocker::Unit(stuck)), 0),
        [
            "unit 2 \"use the parser\" needs it",
            "  unit 3 \"ship the release\" its session waits on it"
        ]
    );
}

#[test]
fn a_question_three_units_wait_on_is_told_once_and_counts_all_three() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let key = ask(&mut tracker, "deploy-key", "Which deploy key?", 0);
    add(
        &mut tracker,
        "deploy staging",
        std::slice::from_ref(&key),
        1,
    );
    add(
        &mut tracker,
        "deploy production",
        std::slice::from_ref(&key),
        2,
    );
    let session = add(&mut tracker, "rotate secrets", &[], 3);
    let claimed = claim(&mut tracker, 4);
    assert_eq!(claimed.unit.id, session);
    wait_in_session(&mut store, &claimed, vec![key], 5);
    let told = news(store.sql().unwrap(), Cursor::START, at(6), USAGE).unwrap();
    let asked: Vec<_> = told
        .items
        .iter()
        .filter(|item| item.kind == NewsKind::QuestionAsked)
        .collect();
    assert_eq!(asked.len(), 1, "{:?}", told.items);
    assert_eq!(asked[0].waiting, Some(3));
    assert_eq!(
        asked[0].says,
        "q:deploy-key \"Which deploy key?\" is asked, and 3 units wait on it"
    );
    let again = news(store.sql().unwrap(), told.cursor, at(7), USAGE).unwrap();
    assert!(again.items.is_empty(), "{:?}", again.items);
}

#[test]
fn the_same_cursor_twice_returns_the_same_news() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = add(&mut tracker, "fix the parser", &[], 0);
    let claimed = claim(&mut tracker, 1);
    let middle = Cursor::now(store.sql().unwrap(), Cursor::START, at(1)).unwrap();
    Tracker::new(&mut store)
        .escalate(id, claimed.attempt, "stuck", at(2))
        .unwrap();
    let mut tracker = Tracker::new(&mut store);
    ask(&mut tracker, "which", "Which way?", 3);
    let first = news(store.sql().unwrap(), middle, at(4), USAGE).unwrap();
    let second = news(store.sql().unwrap(), middle, at(4), USAGE).unwrap();
    assert_eq!(first, second);
    assert_eq!(
        first.items.iter().map(|item| item.kind).collect::<Vec<_>>(),
        [
            NewsKind::UnitStuck,
            NewsKind::QuestionAsked,
            NewsKind::AllWaitOnTheOperator
        ]
    );
    let parsed: Cursor = first.cursor.to_string().parse().unwrap();
    assert_eq!(parsed, first.cursor);
}

#[test]
fn a_cursor_that_is_not_three_numbers_is_refused_with_its_shape() {
    for wrong in ["", "4812", "1.2", "1.2.x", "1.-2.3", "1.2.3.4"] {
        let error = wrong.parse::<Cursor>().unwrap_err();
        assert!(matches!(error, Error::NotACursor(_)), "{wrong}");
        assert!(
            error.to_string().contains("three numbers joined by dots"),
            "{error}"
        );
    }
}

#[test]
fn every_kind_of_news_is_read_from_the_state_in_its_tier() {
    let db = Db::new();
    let mut store = db.store();
    let opened = Runs::new(&mut store)
        .up(
            &Up {
                lanes: Some(2),
                ..Up::default()
            },
            at(0),
        )
        .unwrap();
    let run = opened.run;
    let mut tracker = Tracker::new(&mut store);
    let landed = add(&mut tracker, "land me", &[], 1);
    let refused = add(&mut tracker, "refuse me", &[], 1);
    let broken = add(&mut tracker, "meet a broken branch", &[], 1);
    let handed_back = add(&mut tracker, "hand me back", &[], 1);
    let finished = add(&mut tracker, "finish me", &[], 1);
    let stuck = add(&mut tracker, "get stuck", &[], 1);
    let mut candidates = Vec::new();
    for id in [landed, refused, broken] {
        let claimed = claim(&mut tracker, 2);
        assert_eq!(claimed.unit.id, id);
        let (_, candidate) = tracker
            .hand_off(
                id,
                claimed.attempt,
                &hand_off_of(&format!("c{}", id.0)),
                at(2),
            )
            .unwrap();
        candidates.push(candidate);
    }
    let claimed = claim(&mut tracker, 3);
    tracker
        .release(
            handed_back,
            claimed.attempt,
            "the session gave it back",
            at(3),
        )
        .unwrap();
    let claimed = claim(&mut tracker, 3);
    assert_eq!(claimed.unit.id, handed_back);
    let claimed = claim(&mut tracker, 3);
    tracker
        .finish(finished, claimed.attempt, "nothing to change", at(3))
        .unwrap();
    let claimed = claim(&mut tracker, 4);
    tracker
        .escalate(stuck, claimed.attempt, "the grammar is ambiguous", at(4))
        .unwrap();
    let taken = tracker
        .take(at(5), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    assert_eq!(taken.unit.id, landed);
    let taken = tracker
        .take(at(5), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    assert_eq!(taken.unit.id, refused);
    let taken = tracker
        .take(at(5), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    assert_eq!(taken.unit.id, broken);
    rebased_onto(&mut store, broken, 1, "t1", 6);
    let mut tracker = Tracker::new(&mut store);
    tracker
        .put_back_on_broken_base(broken, candidates[2], "t1", "the branch is broken", at(6))
        .unwrap();
    tracker
        .land(landed, candidates[0], "abc123", at(8))
        .unwrap();
    let waits = add(&mut tracker, "wait a long time", &[], 9);
    let claimed = claim(&mut tracker, 9);
    assert_eq!(claimed.unit.id, waits);
    wait_in_session(&mut store, &claimed, vec![On::Time(at(1800))], 9);
    Tracker::new(&mut store)
        .resume("lane-1", TTL, at(2000))
        .unwrap();
    Tracker::new(&mut store)
        .refuse(refused, candidates[1], &json!({}), "the tests fail", at(7))
        .unwrap();
    Runs::new(&mut store)
        .do_not_count_with_cause(
            waits,
            claimed.attempt,
            "429",
            tracker::Cause::ProviderLimit,
            at(2001),
        )
        .unwrap();
    Tracker::new(&mut store)
        .release(waits, claimed.attempt, "the session ended", at(2001))
        .unwrap();
    Runs::new(&mut store)
        .leave_down(run.id, 2, "it died twice in ten minutes", || at(2002))
        .unwrap();
    let mut tracker = Tracker::new(&mut store);
    ask(&mut tracker, "which", "Which way?", 2003);
    let down = Runs::new(&mut store)
        .down(Some(jiff::SignedDuration::ZERO), at(2004))
        .unwrap();
    assert!(Runs::new(&mut store).close(&down, || at(2005)).unwrap());
    let told = news(store.sql().unwrap(), Cursor::START, at(2200), USAGE).unwrap();
    let seen: Vec<(NewsKind, Tier)> = told
        .items
        .iter()
        .map(|item| (item.kind, item.kind.tier()))
        .collect();
    assert_eq!(
        seen,
        [
            (NewsKind::HandedBack, Tier::Summary),
            (NewsKind::Finished, Tier::Summary),
            (NewsKind::UnitStuck, Tier::Wake),
            (NewsKind::BranchBroken, Tier::Wake),
            (NewsKind::Refused, Tier::Summary),
            (NewsKind::Landed, Tier::Summary),
            (NewsKind::BranchMended, Tier::Summary),
            (NewsKind::LongWait, Tier::Summary),
            (NewsKind::UsageLimit, Tier::Summary),
            (NewsKind::LaneLeftDown, Tier::Wake),
            (NewsKind::QuestionAsked, Tier::Wake),
            (NewsKind::RunEnded, Tier::Wake),
        ]
    );
    let broken_item = &told.items[3];
    assert_eq!(
        (broken_item.unit, broken_item.commit.as_deref()),
        (Some(broken), Some("t1"))
    );
    assert_eq!(told.items[5].commit.as_deref(), Some("abc123"));
    assert_eq!(told.items[9].lane.as_deref(), Some("lane-2"));
    assert_eq!(told.items[11].run, Some(run.id));
    assert!(
        kinds(&store, told.cursor, 2201).is_empty(),
        "news after the cursor it returned is empty"
    );
}

#[test]
fn a_runs_end_counts_what_it_left_and_says_the_same_once_the_units_move_on() {
    let db = Db::new();
    let mut store = db.store();
    let up = Up {
        lanes: Some(1),
        ..Up::default()
    };
    Runs::new(&mut store).up(&up, at(0)).unwrap();
    let mut tracker = Tracker::new(&mut store);
    handed(&mut tracker, "land me", 1);
    add(&mut tracker, "fix the parser", &[], 2);
    let stuck = claim(&mut tracker, 2);
    tracker
        .escalate(stuck.unit.id, stuck.attempt, "needs the owner", at(3))
        .unwrap();
    add(&mut tracker, "rename the module", &[], 4);
    let after = Cursor::now(store.sql().unwrap(), Cursor::START, at(10)).unwrap();
    let down = Runs::new(&mut store)
        .down(Some(jiff::SignedDuration::ZERO), at(10))
        .unwrap();
    assert!(Runs::new(&mut store).close(&down, || at(10)).unwrap());
    let says = |store: &Store| -> Vec<String> {
        news(store.sql().unwrap(), after, at(100), USAGE)
            .unwrap()
            .items
            .into_iter()
            .filter(|item| item.kind == NewsKind::RunEnded)
            .map(|item| item.says)
            .collect()
    };
    let left = [format!(
        "run {} ended. It left 1 ready to land, 1 stuck, 1 queued and 0 waiting",
        down.id
    )];
    assert_eq!(says(&store), left);
    claim(&mut Tracker::new(&mut store), 20);
    assert_eq!(says(&store), left);
}

#[test]
fn every_unit_left_waiting_on_the_owner_is_told_once_something_moved() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let key = ask(&mut tracker, "deploy-key", "Which deploy key?", 0);
    add(&mut tracker, "deploy staging", &[key], 1);
    let free = add(&mut tracker, "rename the module", &[], 2);
    let claimed = claim(&mut tracker, 3);
    assert_eq!(claimed.unit.id, free);
    let before = Cursor::now(store.sql().unwrap(), Cursor::START, at(3)).unwrap();
    assert!(!kinds(&store, Cursor::START, 4).contains(&NewsKind::AllWaitOnTheOperator));
    Tracker::new(&mut store)
        .finish(free, claimed.attempt, "", at(5))
        .unwrap();
    assert_eq!(
        kinds(&store, before, 6),
        [NewsKind::Finished, NewsKind::AllWaitOnTheOperator]
    );
    let after = Cursor::now(store.sql().unwrap(), before, at(6)).unwrap();
    assert!(
        kinds(&store, after, 7).is_empty(),
        "with nothing new it is not told again"
    );
    Tracker::new(&mut store)
        .note(UnitId(1), "asked again", at(8))
        .unwrap();
    assert!(
        kinds(&store, after, 9).is_empty(),
        "a note moves nothing, so it tells nothing"
    );
}

fn job_moves(
    store: &mut Store,
    from: machines::job::State,
    event: machines::job::Event,
    second: i64,
) {
    let mut change = store.change().unwrap();
    change
        .transition(1, from, event, "jobs", "", json!({}), at(second))
        .unwrap();
    change.commit().unwrap();
}

#[test]
fn a_job_that_starts_and_ends_does_not_tell_again_that_every_unit_left_waits_on_the_owner() {
    use machines::job::{Event as JobEvent, State as JobState};

    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let parked = add(&mut tracker, "deploy staging", &[], 0);
    tracker.park(parked, "not this week", at(1)).unwrap();
    let stuck = add(&mut tracker, "rename the module", &[], 2);
    stick(&mut tracker, Cause::NeedsOperator, "two modules match", 3);
    assert_eq!(
        kinds(&store, Cursor::START, 4),
        [NewsKind::UnitStuck, NewsKind::AllWaitOnTheOperator]
    );
    let told = Cursor::now(store.sql().unwrap(), Cursor::START, at(4)).unwrap();

    job_moves(&mut store, JobState::Launching, JobEvent::Started, 10);
    assert_eq!(kinds(&store, told, 11), [], "a job's start moves no unit");
    let started = Cursor::now(store.sql().unwrap(), told, at(11)).unwrap();
    assert!(started.transition > told.transition);
    job_moves(&mut store, JobState::Running, JobEvent::Exited, 20);
    assert_eq!(kinds(&store, started, 21), [], "a job's end moves no unit");
    assert_eq!(kinds(&store, told, 21), []);
    let ended = Cursor::now(store.sql().unwrap(), started, at(21)).unwrap();

    let mut tracker = Tracker::new(&mut store);
    tracker.requeue(stuck, "take the first", at(30)).unwrap();
    stick(&mut tracker, Cause::NeedsOperator, "the first is gone", 31);
    job_moves(&mut store, JobState::Launching, JobEvent::Started, 32);
    let again = news(store.sql().unwrap(), ended, at(33), USAGE).unwrap();
    let all_wait: Vec<_> = again
        .items
        .iter()
        .filter(|item| item.kind == NewsKind::AllWaitOnTheOperator)
        .map(|item| item.at)
        .collect();
    assert_eq!(
        all_wait,
        [at(31)],
        "told once, as of the unit's move and not the job's"
    );
    assert_eq!(kinds(&store, again.cursor, 34), []);

    ask(&mut Tracker::new(&mut store), "which", "Which module?", 40);
    assert_eq!(
        kinds(&store, again.cursor, 41),
        [NewsKind::QuestionAsked, NewsKind::AllWaitOnTheOperator]
    );
}

fn stick(tracker: &mut Tracker<'_>, cause: Cause, why: &str, second: i64) {
    let claimed = claim(tracker, second);
    tracker
        .escalate_with_cause(claimed.unit.id, claimed.attempt, why, cause, at(second))
        .unwrap();
}

fn tried(event: Event, note: &str, second: i64) -> Tried {
    Tried {
        event,
        actor: OWNER_ACTOR.to_owned(),
        at: at(second),
        note: note.to_owned(),
    }
}

#[test]
fn a_unit_stuck_again_for_one_cause_shows_how_often_and_what_was_tried_until_it_hands_off() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = add(&mut tracker, "fetch the crates", &[], 0);
    stick(&mut tracker, Cause::Disk, "the disk is full", 1);
    tracker.requeue(id, "freed the disk", at(3)).unwrap();
    stick(&mut tracker, Cause::Network, "no route", 4);
    tracker.requeue(id, "the network is back", at(6)).unwrap();
    stick(&mut tracker, Cause::Network, "no route again", 7);
    tracker.note(id, "restarted the proxy", at(9)).unwrap();
    let found = stuck_units(store.sql().unwrap()).unwrap();
    assert_eq!(
        found,
        [StuckUnit {
            incident: found[0].incident,
            cause: Cause::Network,
            unit: id,
            title: String::from("fetch the crates"),
            why: String::from("no route again"),
            since: at(7),
            in_a_row: 2,
            tried: vec![
                tried(Event::Requeue, "the network is back", 6),
                tried(Event::Note, "restarted the proxy", 9),
            ],
        }],
        "the note is something tried, never the reason, and the disk stick is another cause"
    );
    assert!(
        found[0].incident.is_some(),
        "a note leaves a stuck unit in its incident"
    );

    let mut tracker = Tracker::new(&mut store);
    tracker.requeue(id, "try the new proxy", at(10)).unwrap();
    let claimed = claim(&mut tracker, 11);
    let (_, candidate) = tracker
        .hand_off(id, claimed.attempt, &hand_off_of("c1"), at(12))
        .unwrap();
    tracker
        .take(at(13), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    tracker
        .escalate_landing(
            id,
            candidate,
            &json!({}),
            "no route to push",
            Cause::Network,
            at(14),
        )
        .unwrap();
    let found = stuck_units(store.sql().unwrap()).unwrap();
    assert_eq!((found[0].in_a_row, found[0].since), (1, at(14)));
    assert!(found[0].tried.is_empty(), "{:?}", found[0].tried);
}

fn told_before(store: &Store, unit: UnitId, attempt: u32) -> (Vec<(u32, String)>, Vec<Tried>) {
    let before = before_attempt(store.sql().unwrap(), unit, attempt).unwrap();
    let ended = before.ended.into_iter();
    (
        ended.map(|ended| (ended.attempt, ended.why)).collect(),
        before.owner_said,
    )
}

#[test]
fn an_attempt_is_told_the_note_of_one_acting_for_the_owner() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = add(&mut tracker, "say hello", &[], 0);
    stick(&mut tracker, Cause::Network, "no route", 1);
    let overseer = Acting::new("overseer-2", "network was down").unwrap();
    Tracker::new(&mut store)
        .acting(&overseer)
        .requeue(id, "network was down", at(2))
        .unwrap();
    let (_, said) = told_before(&store, id, 2);
    let said: Vec<_> = said
        .iter()
        .map(|tried| (&*tried.actor, &*tried.note))
        .collect();
    assert_eq!(said, [("overseer-2", "network was down")]);
}

#[test]
fn an_attempt_is_told_the_findings_and_the_owners_note_past_a_stop_and_a_requeue_by_the_factory() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = add(&mut tracker, "say hello", &[], 0);
    stick(&mut tracker, Cause::Unclassified, "say it louder", 1);
    tracker.requeue(id, "use capitals", at(2)).unwrap();
    let stopped = claim(&mut tracker, 3);
    tracker
        .release_with_cause(id, stopped.attempt, "stopped", Cause::StopTime, at(4))
        .unwrap();
    stick(&mut tracker, Cause::Network, "no route", 5);
    tracker
        .requeue_by_factory(id, "it may have passed", at(6))
        .unwrap();
    assert_eq!(
        before_attempt(store.sql().unwrap(), id, 1).unwrap(),
        BeforeAttempt::default()
    );
    let told = (
        vec![
            (1, String::from("say it louder")),
            (2, String::from("stopped")),
            (3, String::from("no route")),
        ],
        vec![tried(Event::Requeue, "use capitals", 2)],
    );
    assert_eq!(told_before(&store, id, 4), told);

    let fourth = claim(&mut Tracker::new(&mut store), 7);
    wait_in_session(&mut store, &fourth, vec![On::Time(at(100))], 8);
    let mut tracker = Tracker::new(&mut store);
    tracker.park(id, "wait for the choir", at(9)).unwrap();
    tracker.unpark(id, "", at(10)).unwrap();
    assert_eq!(
        told_before(&store, id, 4),
        told,
        "nothing written once the attempt began changes what it is told"
    );
}

#[test]
fn an_attempt_that_ended_before_its_session_or_on_a_question_hides_no_findings_and_no_note() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = add(&mut tracker, "say hello", &[], 0);
    stick(&mut tracker, Cause::Unclassified, "say it louder", 1);
    tracker.requeue(id, "use capitals", at(2)).unwrap();
    let no_session = "Cannot gather the issue: HTTP 502";
    stick(&mut tracker, Cause::Unclassified, no_session, 3);
    tracker.requeue(id, "", at(4)).unwrap();
    let mut told = (
        vec![
            (1, String::from("say it louder")),
            (2, String::from(no_session)),
        ],
        vec![tried(Event::Requeue, "use capitals", 2)],
    );
    assert_eq!(told_before(&store, id, 3), told);

    let mut tracker = Tracker::new(&mut store);
    let asks = "needs: which greeting?";
    stick(&mut tracker, Cause::Unclassified, asks, 5);
    tracker.park(id, "ask the choir", at(6)).unwrap();
    tracker.unpark(id, "the long one", at(7)).unwrap();
    told.0.push((3, String::from(asks)));
    told.1.extend([
        tried(Event::Park, "ask the choir", 6),
        tried(Event::Unpark, "the long one", 7),
    ]);
    assert_eq!(told_before(&store, id, 4), told);
}

#[test]
fn a_refused_unit_is_told_the_refusal_and_nothing_from_before_its_hand_off() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = add(&mut tracker, "say hello", &[], 0);
    stick(&mut tracker, Cause::Unclassified, "say it louder", 1);
    tracker.requeue(id, "use capitals", at(2)).unwrap();
    let claimed = claim(&mut tracker, 3);
    let (_, candidate) = tracker
        .hand_off(id, claimed.attempt, &hand_off_of("c1"), at(4))
        .unwrap();
    tracker
        .take(at(5), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    tracker
        .refuse(id, candidate, &json!({}), "the tests fail on main", at(6))
        .unwrap();
    assert_eq!(
        told_before(&store, id, 3),
        (vec![(2, String::from("the tests fail on main"))], vec![])
    );
}

#[test]
fn a_note_hides_neither_why_a_needed_unit_is_stuck_nor_a_long_wait() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let stuck = add(&mut tracker, "fetch the crates", &[], 0);
    stick(&mut tracker, Cause::Network, "no route", 1);
    let waiter = add(&mut tracker, "build the crates", &[], 3);
    let claimed = claim(&mut tracker, 3);
    wait_in_session(&mut store, &claimed, vec![On::Unit(stuck)], 4);
    let before = Cursor::now(store.sql().unwrap(), Cursor::START, at(5)).unwrap();
    let mut tracker = Tracker::new(&mut store);
    for id in [stuck, waiter] {
        tracker.note(id, "restarted the proxy", at(6)).unwrap();
    }
    let waiting = tracker::wait_of(store.sql().unwrap(), waiter, at(7))
        .unwrap()
        .unwrap();
    assert!(
        matches!(&waiting.things[0].stands, Stands::Stalled { note, .. } if note == "no route"),
        "{:?}",
        waiting.things
    );
    assert!(kinds(&store, before, 8).is_empty());
    let later = 4 + tracker::LONG_WAIT.as_secs() + tracker::SETTLED_AFTER.as_secs() + 1;
    assert_eq!(kinds(&store, before, later), [NewsKind::LongWait]);
}

fn handed(tracker: &mut Tracker<'_>, title: &str, second: i64) -> (UnitId, tracker::CandidateId) {
    let id = add(tracker, title, &[], second);
    let claimed = claim(tracker, second);
    assert_eq!(claimed.unit.id, id);
    let (_, candidate) = tracker
        .hand_off(id, claimed.attempt, &hand_off_of(title), at(second))
        .unwrap();
    (id, candidate)
}

fn breaks(store: &Store, after: Cursor, second: i64) -> Vec<(NewsKind, Option<String>)> {
    news(store.sql().unwrap(), after, at(second), USAGE)
        .unwrap()
        .items
        .into_iter()
        .filter(|item| matches!(item.kind, NewsKind::BranchBroken | NewsKind::BranchMended))
        .map(|item| (item.kind, item.commit))
        .collect()
}

#[test]
fn a_second_break_after_a_mend_is_told_though_the_same_candidate_meets_it() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let (waiting, candidate) = handed(&mut tracker, "wait out the breaks", 0);
    let (fix, fix_candidate) = handed(&mut tracker, "fix the branch", 0);
    tracker
        .take(at(1), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    rebased_onto(&mut store, waiting, 1, "t1", 1);
    Tracker::new(&mut store)
        .put_back_on_broken_base(waiting, candidate, "t1", "broken at t1", at(1))
        .unwrap();
    assert_eq!(
        tracker::broken_branch(store.sql().unwrap()).unwrap()[0].commit,
        "t1"
    );
    let mut tracker = Tracker::new(&mut store);
    let taken = tracker
        .take(at(2), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    assert_eq!(taken.unit.id, fix);
    tracker.land(fix, fix_candidate, "t2", at(2)).unwrap();
    assert!(
        tracker::broken_branch(store.sql().unwrap())
            .unwrap()
            .is_empty(),
        "status says the branch is mended once a landing passes, as news does"
    );
    let mut tracker = Tracker::new(&mut store);
    tracker
        .take(at(3), Some("t2"), &LanderTakes::Every)
        .unwrap()
        .unwrap();
    rebased_onto(&mut store, waiting, 1, "t3", 3);
    Tracker::new(&mut store)
        .put_back_on_broken_base(waiting, candidate, "t3", "broken at t3", at(3))
        .unwrap();
    assert_eq!(
        breaks(&store, Cursor::START, 30),
        [
            (NewsKind::BranchBroken, Some(String::from("t1"))),
            (NewsKind::BranchMended, Some(String::from("t2"))),
            (NewsKind::BranchBroken, Some(String::from("t3"))),
        ]
    );
    assert_eq!(
        tracker::broken_branch(store.sql().unwrap()).unwrap()[0].commit,
        "t3"
    );
}

#[test]
fn a_put_back_whose_base_is_known_to_fail_from_the_same_files_elsewhere_is_a_break() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let (waiting, candidate) = handed(&mut tracker, "wait out the break", 0);
    tracker
        .take(at(1), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    ended_effect(
        &mut store,
        waiting,
        1,
        "rebase",
        "{}",
        &json!({ "rebase": "onto", "head": "h", "onto": "merge", "changed": true }).to_string(),
        1,
    );
    ended_effect(
        &mut store,
        waiting,
        1,
        tracker::AT_BASE_STEP,
        &json!({ "check": "tests", "command": ["tests"], "commit": "merge" }).to_string(),
        &json!({ "at_base": "fail" }).to_string(),
        1,
    );
    Tracker::new(&mut store)
        .put_back_on_broken_base(waiting, candidate, "merge", "broken", at(1))
        .unwrap();
    assert_eq!(
        breaks(&store, Cursor::START, 30),
        [(NewsKind::BranchBroken, Some(String::from("merge")))]
    );
    let broken = tracker::broken_branch(store.sql().unwrap()).unwrap();
    assert_eq!(broken[0].commit, "merge");
    assert_eq!(broken[0].failing, ["tests"]);
}

#[test]
fn an_ordinary_put_back_is_not_a_break_and_does_not_hide_a_later_one() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let (id, candidate) = handed(&mut tracker, "land me", 0);
    tracker
        .take(at(1), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    tracker
        .put_back_not_counted_with_cause(id, candidate, "429", tracker::Cause::ProviderLimit, at(1))
        .unwrap();
    let first = news(store.sql().unwrap(), Cursor::START, at(20), USAGE).unwrap();
    assert_eq!(
        first.items.iter().map(|item| item.kind).collect::<Vec<_>>(),
        [NewsKind::UsageLimit]
    );
    let mut tracker = Tracker::new(&mut store);
    tracker
        .take(at(21), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    rebased_onto(&mut store, id, 1, "t1", 21);
    Tracker::new(&mut store)
        .put_back_on_broken_base(id, candidate, "t1", "broken at t1", at(21))
        .unwrap();
    assert_eq!(
        breaks(&store, first.cursor, 40),
        [(NewsKind::BranchBroken, Some(String::from("t1")))]
    );
}

#[test]
fn a_unit_landed_through_its_pull_request_is_landed_not_finished() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = add(&mut tracker, "merge my pull request", &[], 0);
    let claimed = claim(&mut tracker, 1);
    ended_effect(
        &mut store,
        id,
        claimed.attempt,
        tracker::PULL_REQUEST_LANDED_STEP,
        &json!({ "commit": "def456" }).to_string(),
        "{}",
        2,
    );
    Tracker::new(&mut store)
        .finish(id, claimed.attempt, "landed def456", at(3))
        .unwrap();
    let told = news(store.sql().unwrap(), Cursor::START, at(20), USAGE).unwrap();
    assert_eq!(
        told.items
            .iter()
            .map(|item| (item.kind, item.commit.as_deref()))
            .collect::<Vec<_>>(),
        [(NewsKind::Landed, Some("def456"))]
    );
    let landed = tracker::landed_since(store.sql().unwrap(), at(0)).unwrap();
    assert_eq!(
        (landed[0].unit, landed[0].commit.as_deref()),
        (id, Some("def456"))
    );
}

#[test]
fn news_read_in_two_windows_is_the_news_read_in_one() {
    let db = Db::new();
    let mut store = db.store();
    let run = Runs::new(&mut store)
        .up(
            &Up {
                lanes: Some(2),
                ..Up::default()
            },
            at(0),
        )
        .unwrap()
        .run;
    let mut tracker = Tracker::new(&mut store);
    let first = add(&mut tracker, "first", &[], 1);
    let claimed = claim(&mut tracker, 1);
    tracker
        .escalate(first, claimed.attempt, "one", at(2))
        .unwrap();
    let offline = sticks_for(&mut tracker, "offline", &tracker::Cause::Network, 2);
    Runs::new(&mut store)
        .leave_down(run.id, 1, "it died twice", || at(3))
        .unwrap();
    let split = news(store.sql().unwrap(), Cursor::START, at(4), USAGE).unwrap();
    assert!(
        split
            .items
            .iter()
            .all(|item| item.kind != NewsKind::LaneLeftDown),
        "a row younger than SETTLED_AFTER is left for a later read, in case one stamped earlier has not committed yet"
    );
    Runs::new(&mut store)
        .leave_down(run.id, 2, "it died twice", || at(3))
        .unwrap();
    let mut tracker = Tracker::new(&mut store);
    let second = add(&mut tracker, "second", &[], 5);
    let claimed = claim(&mut tracker, 5);
    tracker
        .escalate(second, claimed.attempt, "two", at(6))
        .unwrap();
    let later: Vec<UnitId> = (7..12)
        .map(|second| {
            sticks_for(
                &mut tracker,
                "offline too",
                &tracker::Cause::Network,
                second,
            )
        })
        .collect();
    let rest = news(store.sql().unwrap(), split.cursor, at(200), USAGE).unwrap();
    let whole = news(store.sql().unwrap(), Cursor::START, at(200), USAGE).unwrap();
    let told = |items: Vec<tracker::NewsItem>| {
        items
            .into_iter()
            .filter(|item| item.kind != NewsKind::AllWaitOnTheOperator)
            .collect::<Vec<_>>()
    };
    let mut joined = told(split.items.clone());
    joined.extend(told(rest.items.clone()));
    let of = |items: &[tracker::NewsItem]| match incidents_in(items).as_slice() {
        [one] => one.clone(),
        other => panic!("one incident is one item: {other:?}"),
    };
    let (begun, went_on, all) = (of(&split.items), of(&rest.items), of(&whole.items));
    assert_eq!(begun.incident, went_on.incident);
    assert_eq!((begun.held_before, went_on.held_before), (Some(0), Some(1)));
    assert_eq!(units_of(&begun), [offline]);
    assert_eq!(units_of(&went_on), later);
    assert_eq!(units_of(&all).len(), 6);
    assert_eq!(
        one_item_per_incident(joined),
        one_item_per_incident(told(whole.items.clone())),
        "every unit waiting on the owner is the state at each read, so it is left out"
    );
    assert_eq!(rest.cursor, whole.cursor);
    assert_eq!(
        whole
            .items
            .iter()
            .filter(|item| item.kind == NewsKind::LaneLeftDown)
            .count(),
        2,
        "two lanes left down with one time are both told"
    );
}

fn sticks_for(
    tracker: &mut Tracker<'_>,
    title: &str,
    cause: &tracker::Cause,
    second: i64,
) -> UnitId {
    let id = add(tracker, title, &[], second);
    let claimed = claim(tracker, second);
    assert_eq!(claimed.unit.id, id);
    tracker
        .escalate_with_cause(id, claimed.attempt, title, cause.clone(), at(second))
        .unwrap();
    id
}

fn stuck_news(store: &Store, after: Cursor, second: i64) -> Vec<tracker::NewsItem> {
    news(store.sql().unwrap(), after, at(second), USAGE)
        .unwrap()
        .items
        .into_iter()
        .filter(|item| item.kind == NewsKind::UnitStuck)
        .collect()
}

fn incidents_in(items: &[tracker::NewsItem]) -> Vec<tracker::NewsItem> {
    items
        .iter()
        .filter(|item| item.incident.is_some())
        .cloned()
        .collect()
}

fn units_of(item: &tracker::NewsItem) -> Vec<UnitId> {
    item.units
        .iter()
        .flatten()
        .map(|stuck| stuck.unit)
        .collect()
}

fn one_item_per_incident(items: Vec<tracker::NewsItem>) -> Vec<tracker::NewsItem> {
    let mut merged: Vec<tracker::NewsItem> = Vec::new();
    for mut item in items {
        if item.incident.is_some() {
            item.says = String::from("counts the units of its own window");
            if let Some(known) = merged
                .iter_mut()
                .find(|known| known.incident == item.incident)
            {
                known
                    .units
                    .as_mut()
                    .unwrap()
                    .extend(item.units.unwrap_or_default());
                continue;
            }
        }
        merged.push(item);
    }
    merged
}

#[test]
fn six_units_stuck_on_the_network_over_ten_minutes_are_one_item_naming_six() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let units: Vec<UnitId> = (0..6)
        .map(|n| sticks_for(&mut tracker, "fetch", &tracker::Cause::Network, n * 120))
        .collect();
    let told = stuck_news(&store, Cursor::START, 700);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(units_of(&told[0]), units);
    assert_eq!(
        (
            told[0].at,
            told[0].cause.clone(),
            told[0].held_before,
            told[0].unit
        ),
        (at(0), Some(tracker::Cause::Network), Some(0), None)
    );
    assert_eq!(told[0].kind.tier(), Tier::Wake);
    assert_eq!(
        told[0].says,
        "6 units are stuck for one machine-wide cause, network"
    );
    let first: i64 = store
        .sql()
        .unwrap()
        .query_row(
            "SELECT min(id) FROM transition WHERE event = 'escalate'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(told[0].incident, Some(first));
    let stuck = stuck_units(store.sql().unwrap()).unwrap();
    assert_eq!(stuck.len(), 6);
    assert!(
        stuck.iter().all(|unit| unit.incident == Some(first)),
        "status names the incident news named: {stuck:?}"
    );
}

#[test]
fn an_incident_goes_on_while_each_escalation_is_within_the_gap_of_the_one_before() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let gap = tracker::INCIDENT_GAP.as_secs();
    let network = tracker::Cause::Network;
    let first = sticks_for(&mut tracker, "first", &network, 0);
    let disk = sticks_for(&mut tracker, "disk", &tracker::Cause::Disk, 1);
    let second = sticks_for(&mut tracker, "second", &network, gap);
    let third = sticks_for(&mut tracker, "third", &network, 2 * gap);
    let apart = sticks_for(&mut tracker, "apart", &network, 3 * gap + 1);
    let hours_later = sticks_for(&mut tracker, "hours later", &network, 3 * gap + 7201);
    let told = stuck_news(&store, Cursor::START, 4 * gap + 7201);
    assert_eq!(
        told.iter().map(units_of).collect::<Vec<_>>(),
        [
            vec![first, second, third],
            vec![disk],
            vec![apart],
            vec![hours_later]
        ]
    );
    let ids: std::collections::BTreeSet<_> = told.iter().map(|item| item.incident).collect();
    assert_eq!(ids.len(), 4);
}

#[test]
fn six_units_stuck_on_a_failed_gate_are_six_items() {
    for cause in [
        tracker::Cause::Unclassified,
        tracker::Cause::Harness,
        tracker::Cause::StopTime,
        tracker::Cause::FixRounds,
        tracker::Cause::ConflictRounds,
        tracker::Cause::MovedBaseRounds,
        tracker::Cause::BaseKeptMoving,
        tracker::Cause::NeedsOperator,
        tracker::Cause::Named(String::from("network")),
    ] {
        let db = Db::new();
        let mut store = db.store();
        let mut tracker = Tracker::new(&mut store);
        let units: Vec<Option<UnitId>> = (0..6)
            .map(|second| Some(sticks_for(&mut tracker, "gate failed", &cause, second)))
            .collect();
        let told = stuck_news(&store, Cursor::START, 10);
        assert_eq!(
            told.iter().map(|item| item.unit).collect::<Vec<_>>(),
            units,
            "{cause} is not a cause the machine shares"
        );
        assert!(incidents_in(&told).is_empty());
        let stuck = stuck_units(store.sql().unwrap()).unwrap();
        assert!(stuck.iter().all(|unit| unit.incident.is_none()));
    }
}

#[test]
fn every_machine_wide_cause_groups_its_units() {
    use tracker::Cause;
    for cause in [
        Cause::StoreLock,
        Cause::GithubRateLimit,
        Cause::Network,
        Cause::Disk,
        Cause::AnotherBuild,
        Cause::ProviderLimit,
        Cause::MissingCheckProgram {
            check: String::from("tests"),
            program: String::from("carg0"),
        },
    ] {
        let db = Db::new();
        let mut store = db.store();
        let mut tracker = Tracker::new(&mut store);
        let units = [1, 2].map(|second| sticks_for(&mut tracker, "stuck", &cause, second));
        let told = stuck_news(&store, Cursor::START, 10);
        assert_eq!(told.len(), 1, "{cause}: {told:?}");
        assert_eq!(units_of(&told[0]), units);
    }
}

#[test]
fn a_requeued_unit_stuck_again_in_its_incident_wakes_again_and_is_not_counted_as_held_before() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let network = tracker::Cause::Network;
    let again = sticks_for(&mut tracker, "again", &network, 0);
    sticks_for(&mut tracker, "still stuck", &network, 1);
    let first = news(store.sql().unwrap(), Cursor::START, at(2), USAGE).unwrap();
    let mut tracker = Tracker::new(&mut store);
    tracker
        .requeue(again, "the network is back", at(3))
        .unwrap();
    let claimed = claim(&mut tracker, 4);
    assert_eq!(claimed.unit.id, again);
    tracker
        .escalate_with_cause(again, claimed.attempt, "timed out", network, at(5))
        .unwrap();
    let told = stuck_news(&store, first.cursor, 6);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].incident, incidents_in(&first.items)[0].incident);
    assert_eq!(
        (units_of(&told[0]), told[0].held_before),
        (vec![again], Some(1))
    );
    let whole = stuck_news(&store, Cursor::START, 6);
    assert_eq!(whole.len(), 1);
    let requeued = tracker::Requeued {
        actor: OWNER_ACTOR.to_owned(),
        at: at(3),
        note: String::from("the network is back"),
    };
    assert_eq!(
        told[0].units.as_ref().unwrap()[0].stuck_again,
        Some(requeued.clone())
    );
    let named = whole[0].units.as_ref().unwrap();
    assert_eq!(
        (&named[0].stuck_again, &named[1].stuck_again),
        (&Some(requeued), &None)
    );
    assert_eq!(named.len(), 2, "a unit is named once: {named:?}");
    assert_eq!(named[0].why, "timed out");
}

#[test]
fn a_cursor_before_a_time_starts_news_at_that_time() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let old = add(&mut tracker, "old", &[], 0);
    let claimed = claim(&mut tracker, 1);
    tracker
        .escalate(old, claimed.attempt, "before", at(1))
        .unwrap();
    ask(&mut tracker, "old-question", "Old?", 2);
    let new = add(&mut tracker, "new", &[], 10);
    let claimed = claim(&mut tracker, 10);
    tracker
        .escalate(new, claimed.attempt, "after", at(10))
        .unwrap();
    ask(&mut tracker, "new-question", "New?", 11);
    let from = Cursor::before(store.sql().unwrap(), at(10)).unwrap();
    let told = news(store.sql().unwrap(), from, at(12), USAGE).unwrap();
    assert_eq!(
        told.items
            .iter()
            .filter(|item| item.kind != NewsKind::AllWaitOnTheOperator)
            .map(|item| (item.kind, item.says.as_str()))
            .collect::<Vec<_>>(),
        [
            (NewsKind::UnitStuck, "after"),
            (
                NewsKind::QuestionAsked,
                "q:new-question \"New?\" is asked, and 0 units wait on it"
            ),
        ]
    );
}

#[test]
fn a_unit_reached_two_ways_is_counted_once_under_its_blocker() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let bottom = add(&mut tracker, "bottom", &[], 0);
    let claimed = claim(&mut tracker, 0);
    tracker
        .escalate(bottom, claimed.attempt, "stuck", at(0))
        .unwrap();
    let left = add(&mut tracker, "left", &[On::Unit(bottom)], 1);
    let right = add(&mut tracker, "right", &[On::Unit(bottom)], 1);
    add(&mut tracker, "top", &[On::Unit(left), On::Unit(right)], 2);
    let graph = WaitGraph::read(store.sql().unwrap()).unwrap();
    assert_eq!(graph.count_above(Blocker::Unit(bottom)), 3);
}

#[test]
fn a_put_back_reads_only_the_rebase_of_its_own_take() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let (waiting, candidate) = handed(&mut tracker, "wait out the break", 0);
    let (fix, fix_candidate) = handed(&mut tracker, "fix the branch", 0);
    tracker
        .take(at(1), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    rebased_onto(&mut store, waiting, 1, "t1", 1);
    Tracker::new(&mut store)
        .put_back_on_broken_base(waiting, candidate, "t1", "broken at t1", at(1))
        .unwrap();
    let mut tracker = Tracker::new(&mut store);
    tracker
        .take(at(2), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    tracker.land(fix, fix_candidate, "t2", at(2)).unwrap();
    tracker
        .take(at(3), Some("t2"), &LanderTakes::Every)
        .unwrap()
        .unwrap();
    tracker
        .put_back(waiting, candidate, &json!({}), "the fetch failed", at(3))
        .unwrap();
    assert!(
        tracker::broken_branch(store.sql().unwrap())
            .unwrap()
            .is_empty(),
        "a put-back before its own rebase is not the old break again"
    );
    assert_eq!(
        breaks(&store, Cursor::START, 30),
        [
            (NewsKind::BranchBroken, Some(String::from("t1"))),
            (NewsKind::BranchMended, Some(String::from("t2"))),
        ]
    );
}

#[test]
fn a_left_down_lander_is_named_by_its_holder_so_a_scope_lander_by_its_scope() {
    let db = Db::new();
    let mut store = db.store();
    let run = Runs::new(&mut store)
        .up(
            &Up {
                lanes: Some(1),
                ..Up::default()
            },
            at(0),
        )
        .unwrap()
        .run;
    let zelda = tracker::ScopeSeats::new(&mut store)
        .seat_of("zelda")
        .unwrap();
    for (seat, second) in [
        (1, 1),
        (tracker::LANDER_SEAT, 2),
        (zelda, 3),
        (tracker::STACK_LANDER_SEAT, 4),
    ] {
        Runs::new(&mut store)
            .leave_down(run.id, seat, "it died twice", || at(second))
            .unwrap();
    }
    let told: Vec<(Option<String>, String)> =
        news(store.sql().unwrap(), Cursor::START, at(200), USAGE)
            .unwrap()
            .items
            .into_iter()
            .filter(|item| item.kind == NewsKind::LaneLeftDown)
            .map(|item| (item.lane, item.says))
            .collect();
    assert_eq!(
        told,
        [
            (
                Some(String::from("lane-1")),
                String::from("lane-1 is left down: it died twice")
            ),
            (
                Some(String::from("lander")),
                String::from("lander is left down: it died twice")
            ),
            (
                Some(String::from("lander.zelda")),
                String::from("lander.zelda is left down: it died twice")
            ),
            (
                Some(String::from("stack-lander")),
                String::from("stack-lander is left down: it died twice")
            ),
        ]
    );
}

fn no_check_yet(_: &str) -> Result<tracker::Probing, String> {
    Ok(tracker::Probing::NotYet {
        why: String::from(
            "no check has reported on pull request #3; the factory merges once one passes",
        ),
    })
}

const THREE_DAYS: i64 = 3 * 24 * 60 * 60;

fn wake_items(store: &Store, after: Cursor, second: i64) -> tracker::News {
    let now = at(second) + tracker::SETTLED_AFTER;
    let mut told = news(store.sql().unwrap(), after, now, USAGE).unwrap();
    told.items.retain(|item| item.kind.tier() == Tier::Wake);
    told
}

#[test]
fn only_a_review_you_can_give_wakes_you_before_three_days() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    add(&mut tracker, "review the fix", &[], 0);
    let claimed = claim(&mut tracker, 1);
    let on = On::Probe {
        name: String::from("owner-pr"),
        arg: String::from("3@abc"),
    };
    wait_in_session(&mut store, &claimed, vec![on], 2);
    assert!(
        wake_items(&store, Cursor::START, 4).items.is_empty(),
        "first confirm who can act on the pull request"
    );
    let review = |store: &mut Store, second, you| {
        let probe = tracker::Probe::new("owner-pr", SignedDuration::ZERO, move |_| {
            let mut people = vec![String::from("reviewer")];
            if you {
                people.push(String::from("operator"));
            }
            Ok(tracker::Probing::WaitsFor {
                action: tracker::RequestedAction::Review,
                why: String::from("pull request #3 needs review"),
                people,
                you,
            })
        });
        tracker::Probes::new(store)
            .run_due(&[probe], &|| at(second))
            .unwrap();
    };
    review(&mut store, 10, false);
    review(&mut store, 50, false);
    let idle = Tracker::new(&mut store)
        .claim("lane", TTL, at(51))
        .unwrap()
        .unwrap_err();
    assert!(
        idle.waits_on_others() && idle.to_string().contains("reviewer"),
        "{idle}"
    );
    let before = wake_items(&store, Cursor::START, 10 + THREE_DAYS - 1);
    assert!(before.items.is_empty(), "{:?}", before.items);
    let reminder = wake_items(&store, before.cursor, 10 + THREE_DAYS);
    assert_eq!(reminder.items.len(), 1, "{:?}", reminder.items);
    let item = &reminder.items[0];
    assert_eq!(item.kind, NewsKind::WaitingOnPeople);
    assert_eq!(item.unit, Some(claimed.unit.id));
    assert!(item.says.contains("reviewer"), "{}", item.says);
    assert!(
        wake_items(&store, reminder.cursor, 20 + THREE_DAYS)
            .items
            .is_empty()
    );
    review(&mut store, 30 + THREE_DAYS, true);
    let mine = wake_items(&store, reminder.cursor, 30 + THREE_DAYS);
    assert_eq!(
        mine.items.len(),
        1,
        "a probe alone can change who should act"
    );
    assert!(mine.items[0].says.contains("waits on you"));
    review(&mut store, 40 + THREE_DAYS, true);
    assert!(
        wake_items(&store, mine.cursor, 50 + THREE_DAYS)
            .items
            .is_empty()
    );
}

fn wait_for_pull_request(store: &mut Store) -> UnitId {
    let mut tracker = Tracker::new(store);
    add(&mut tracker, "review the fix", &[], 0);
    let claimed = claim(&mut tracker, 1);
    wait_in_session(
        store,
        &claimed,
        vec![On::Probe {
            name: String::from("owner-pr"),
            arg: String::from("7@abc"),
        }],
        2,
    );
    claimed.unit.id
}

fn requested(
    store: &mut Store,
    second: i64,
    action: tracker::RequestedAction,
    names: &[&str],
    you: bool,
) {
    let answer = if names.is_empty() {
        tracker::Probing::GoesOn {
            why: String::from("checks running"),
        }
    } else {
        tracker::Probing::WaitsFor {
            action,
            why: format!("{action:?} required"),
            people: names.iter().map(|name| (*name).to_owned()).collect(),
            you,
        }
    };
    let probe = tracker::Probe::new(
        "owner-pr",
        SignedDuration::ZERO,
        move |_| Ok(answer.clone()),
    );
    tracker::Probes::new(store)
        .run_due(&[probe], &|| at(second))
        .unwrap();
}

#[test]
fn reviewing_then_merging_the_same_head_wakes_you_for_each_action() {
    use tracker::RequestedAction::{Merge, Review, RunChecks};

    let db = Db::new();
    let mut store = db.store();
    let id = wait_for_pull_request(&mut store);
    requested(&mut store, 10, Review, &["operator", "ada"], true);
    let review = wake_items(&store, Cursor::START, 10);
    assert_eq!(review.items.len(), 1);
    requested(&mut store, 20, Review, &["ada"], false);
    let others = wake_items(&store, review.cursor, 30);
    assert!(others.items.is_empty());
    let merge_at = 24 * 60 * 60;
    requested(&mut store, merge_at, Merge, &["anyone who may merge"], true);
    let waiting = tracker::wait_of(store.sql().unwrap(), id, at(merge_at))
        .unwrap()
        .unwrap();
    assert!(
        matches!(waiting.things[0].stands, Stands::WaitsFor { since, .. } if since == at(merge_at)),
        "show the age of the merge from the last approval"
    );
    let merge = wake_items(&store, others.cursor, merge_at);
    assert_eq!(merge.items.len(), 1, "the merge needs its own wake");
    assert!(merge.items[0].says.contains("anyone who may merge"));

    requested(
        &mut store,
        merge_at + 10,
        RunChecks,
        &["anyone who may run the checks"],
        true,
    );
    let checks = wake_items(&store, merge.cursor, merge_at + 10);
    assert_eq!(checks.items.len(), 1, "a held check needs its own wake");
    requested(
        &mut store,
        merge_at + 20,
        Merge,
        &["anyone who may merge"],
        true,
    );
    assert!(
        wake_items(&store, checks.cursor, merge_at + 20)
            .items
            .is_empty(),
        "running the check must not repeat the merge wake"
    );
}

#[test]
fn replacing_the_last_reviewer_before_three_days_moves_the_reminder() {
    use tracker::RequestedAction::Review;

    let db = Db::new();
    let mut store = db.store();
    wait_for_pull_request(&mut store);
    requested(&mut store, 10, Review, &["ada"], false);
    let replaced = THREE_DAYS - 3600;
    requested(&mut store, replaced, Review, &["bo"], false);
    let early = wake_items(&store, Cursor::START, replaced + THREE_DAYS - 1);
    assert!(
        early.items.is_empty(),
        "bo was asked later than ada: {:?}",
        early.items
    );
    let reminder = wake_items(&store, early.cursor, replaced + THREE_DAYS);
    assert_eq!(reminder.items.len(), 1);
    assert!(reminder.items[0].says.contains("bo"));
    requested(
        &mut store,
        replaced + THREE_DAYS + 10,
        Review,
        &["cy"],
        false,
    );
    assert!(
        wake_items(&store, reminder.cursor, replaced + 2 * THREE_DAYS + 10)
            .items
            .is_empty(),
        "only one reminder per review wait"
    );
}

fn told_while_polled(
    store: &mut Store,
    mut after: Cursor,
    seconds: std::ops::Range<i64>,
    names: &[&str],
) -> (Vec<(i64, String)>, Cursor) {
    let mut told = Vec::new();
    for second in seconds.step_by(3600) {
        requested(
            store,
            second,
            tracker::RequestedAction::Review,
            names,
            false,
        );
        let read = wake_items(store, after, second);
        after = read.cursor;
        told.extend(read.items.into_iter().map(|item| (second, item.says)));
    }
    (told, after)
}

#[test]
fn a_reminder_that_falls_due_during_a_check_rerun_is_told_once_when_the_wait_shows_again() {
    let db = Db::new();
    let mut store = db.store();
    wait_for_pull_request(&mut store);
    let rerun = 10 + THREE_DAYS - 3600;
    let shown_again = 10 + THREE_DAYS + 3600;
    let (early, after) = told_while_polled(&mut store, Cursor::START, 10..rerun, &["ada"]);
    assert_eq!(early, []);
    let (hidden, after) = told_while_polled(&mut store, after, rerun..shown_again, &[]);
    assert_eq!(hidden, [], "nobody is asked while the checks run");
    let end = shown_again + 2 * THREE_DAYS;
    let (told, _) = told_while_polled(&mut store, after, shown_again..end, &["ada"]);
    assert_eq!(told.len(), 1, "tell the overdue wait once: {told:?}");
    assert_eq!(told[0].0, shown_again);
    assert!(told[0].1.contains("ada"), "{told:?}");
}

#[test]
fn a_reviewer_replaced_across_the_reminder_with_no_news_read_gets_a_reminder_of_their_own() {
    use tracker::RequestedAction::Review;

    let db = Db::new();
    let mut store = db.store();
    wait_for_pull_request(&mut store);
    requested(&mut store, 10, Review, &["ada"], false);
    let back = 10 + THREE_DAYS + 24 * 3600;
    let due = back + THREE_DAYS;
    let (early, after) = told_while_polled(&mut store, Cursor::START, back..due, &["bo"]);
    assert_eq!(early, [], "bo has not waited three days yet");
    let end = due + 2 * THREE_DAYS;
    let (told, _) = told_while_polled(&mut store, after, due..end, &["bo"]);
    assert_eq!(told.len(), 1, "tell bo's own wait once: {told:?}");
    assert_eq!(told[0].0, due);
    assert!(
        told[0].1.contains("bo") && !told[0].1.contains("ada"),
        "{told:?}"
    );
}

#[test]
fn a_reminder_missed_by_a_replaced_reviewer_moves_to_the_earliest_of_those_still_asked() {
    use tracker::RequestedAction::Review;

    let db = Db::new();
    let mut store = db.store();
    wait_for_pull_request(&mut store);
    requested(&mut store, 10, Review, &["ada"], false);
    let joined = 10 + 24 * 3600;
    requested(&mut store, joined, Review, &["ada", "bo"], false);
    requested(&mut store, 20 + THREE_DAYS, Review, &["bo", "cy"], false);
    let early = wake_items(&store, Cursor::START, joined + THREE_DAYS - 1);
    assert_eq!(early.items, []);
    let reminder = wake_items(&store, early.cursor, joined + THREE_DAYS);
    assert_eq!(reminder.items.len(), 1, "{:?}", reminder.items);
    let says = &reminder.items[0].says;
    assert!(says.contains("bo") && !says.contains("cy"), "{says}");
}

#[test]
fn a_reminder_told_before_a_check_rerun_is_not_told_again_after_it() {
    let db = Db::new();
    let mut store = db.store();
    wait_for_pull_request(&mut store);
    let rerun = 10 + THREE_DAYS + 60;
    let (early, after) =
        told_while_polled(&mut store, Cursor::START, 10..10 + THREE_DAYS, &["ada"]);
    assert_eq!(early, []);
    let reminder = wake_items(&store, after, rerun - 1);
    assert_eq!(reminder.items.len(), 1, "{:?}", reminder.items);
    let shown_again = rerun + 2 * 3600;
    let (hidden, after) = told_while_polled(&mut store, reminder.cursor, rerun..shown_again, &[]);
    assert_eq!(hidden, []);
    let end = shown_again + 2 * THREE_DAYS;
    let (again, _) = told_while_polled(&mut store, after, shown_again..end, &["ada"]);
    assert_eq!(again, [], "ada's reminder was already told");
}

#[test]
fn a_reminder_that_checks_hide_before_anyone_reads_it_is_told_once_when_the_wait_shows_again() {
    use tracker::RequestedAction::Review;

    for shown_for in [3, 120] {
        let db = Db::new();
        let mut store = db.store();
        wait_for_pull_request(&mut store);
        requested(&mut store, 10, Review, &["ada"], false);
        let mut after = Cursor::START;
        let due = 10 + THREE_DAYS;
        for shows in [due, due + 3600] {
            requested(&mut store, shows + 1, Review, &["ada"], false);
            requested(&mut store, shows + shown_for, Review, &[], false);
            let hidden = wake_items(&store, after, shows + 1800);
            assert_eq!(hidden.items, [], "nobody is asked while the checks run");
            after = hidden.cursor;
        }
        let shown_again = due + 2 * 3600;
        let end = shown_again + 2 * THREE_DAYS;
        let (told, _) = told_while_polled(&mut store, after, shown_again..end, &["ada"]);
        assert_eq!(told.len(), 1, "shown for {shown_for} s: {told:?}");
        assert_eq!(told[0].0, shown_again);
        assert!(told[0].1.contains("ada"), "{told:?}");
    }
}

fn bo_replaces_ada_after(
    tells_of_ada: impl FnOnce(&mut Store, Timestamp) -> Vec<NewsItem>,
) -> usize {
    use tracker::RequestedAction::Review;

    let db = Db::new();
    let mut store = db.store();
    wait_for_pull_request(&mut store);
    requested(&mut store, 10, Review, &["ada"], false);
    let due = 10 + THREE_DAYS;
    let read = tells_of_ada(&mut store, at(due) + tracker::SETTLED_AFTER);
    let of_ada =
        |item: &NewsItem| item.kind == NewsKind::WaitingOnPeople && item.says.contains("ada");
    assert!(read.iter().any(of_ada), "{read:?}");
    requested(&mut store, due + 60, Review, &["bo"], false);
    let after = Cursor::now(store.sql().unwrap(), Cursor::START, at(due + 60)).unwrap();
    wake_items(&store, after, due + 60 + THREE_DAYS).items.len()
}

const READER: tracker::NewsReader<'static> = tracker::NewsReader {
    usage_limit_ended: USAGE,
    posts_questions: false,
};

#[test]
fn only_a_reminder_that_news_told_uses_up_the_one_of_its_wait() {
    let looked_at = bo_replaces_ada_after(|store, now| {
        let sql = store.sql().unwrap();
        READER.read(sql, Cursor::START, now).unwrap().items
    });
    assert_eq!(looked_at, 1, "a look tells nobody");
    let told = bo_replaces_ada_after(|store, now| {
        news(store.sql().unwrap(), Cursor::START, now, USAGE)
            .unwrap()
            .items
    });
    assert_eq!(told, 0, "only one reminder per review wait");
    let told_as_of_then = bo_replaces_ada_after(|store, now| {
        let settled = now + tracker::SETTLED_AFTER;
        news_up_to(store, Cursor::START, now, settled, USAGE)
            .unwrap()
            .items
    });
    assert_eq!(told_as_of_then, 0, "news up to a time tells it too");
}

#[test]
fn a_reminder_counts_as_told_though_its_reviewer_was_replaced_while_news_was_read() {
    use tracker::RequestedAction::Review;

    let db = Db::new();
    let mut store = db.store();
    wait_for_pull_request(&mut store);
    requested(&mut store, 10, Review, &["ada"], false);
    let now = at(10 + THREE_DAYS) + tracker::SETTLED_AFTER;
    let read = READER
        .read(store.sql().unwrap(), Cursor::START, now)
        .unwrap();
    requested(&mut store, 20 + THREE_DAYS, Review, &["bo"], false);
    read.keep_told(store.sql().unwrap()).unwrap();
    let later = wake_items(&store, read.cursor, 30 + 2 * THREE_DAYS);
    assert_eq!(later.items, [], "only one reminder per review wait");
}

#[test]
fn a_reminder_can_be_told_though_its_wait_ended_while_news_was_read() {
    let db = Db::new();
    let mut store = db.store();
    wait_for_pull_request(&mut store);
    let review = tracker::RequestedAction::Review;
    requested(&mut store, 10, review, &["ada"], false);
    let now = at(10 + THREE_DAYS) + tracker::SETTLED_AFTER;
    let read = READER
        .read(store.sql().unwrap(), Cursor::START, now)
        .unwrap();
    let merged = tracker::Probe::new("owner-pr", SignedDuration::ZERO, |_| {
        Ok(tracker::Probing::Met {
            detail: String::from("merged"),
        })
    });
    let ran = tracker::Probes::new(&mut store).run_due(&[merged], &|| now);
    assert_eq!(ran.unwrap().len(), 1);
    read.keep_told(store.sql().unwrap()).unwrap();
}

#[test]
fn a_reminder_is_told_from_a_store_that_takes_no_writes() {
    let db = Db::new();
    let mut store = db.store();
    wait_for_pull_request(&mut store);
    let review = tracker::RequestedAction::Review;
    requested(&mut store, 10, review, &["ada"], false);
    let read_only = Store::open_to_read(&db.path).unwrap();
    let told = wake_items(&read_only, Cursor::START, 10 + THREE_DAYS);
    assert_eq!(told.items.len(), 1, "{:?}", told.items);
}

#[test]
fn a_reminder_that_falls_due_while_you_are_asked_too_is_told_once_you_have_approved() {
    use tracker::RequestedAction::Review;

    let db = Db::new();
    let mut store = db.store();
    wait_for_pull_request(&mut store);
    requested(&mut store, 10, Review, &["ada"], false);
    requested(&mut store, THREE_DAYS, Review, &["ada", "operator"], true);
    let mine = wake_items(&store, Cursor::START, 20 + THREE_DAYS);
    assert_eq!(mine.items.len(), 1);
    assert!(mine.items[0].says.contains("waits on you"));
    let approved = 30 + THREE_DAYS;
    let end = approved + 2 * THREE_DAYS;
    let (told, _) = told_while_polled(&mut store, mine.cursor, approved..end, &["ada"]);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].0, approved);
}

#[test]
fn a_review_that_still_needs_a_colleague_after_you_approve_can_already_be_due() {
    use tracker::RequestedAction::Review;

    let db = Db::new();
    let mut store = db.store();
    wait_for_pull_request(&mut store);
    requested(&mut store, 10, Review, &["ada"], false);
    requested(&mut store, 30, Review, &["operator", "bo"], true);
    let mine = wake_items(&store, Cursor::START, 40 + THREE_DAYS);
    assert_eq!(mine.items.len(), 1);
    requested(&mut store, 50 + THREE_DAYS, Review, &["bo"], false);
    let reminder = wake_items(&store, mine.cursor, 50 + THREE_DAYS);
    assert_eq!(reminder.items.len(), 1, "bo has already waited three days");
    assert!(reminder.items[0].says.contains("bo"));
}

#[test]
fn a_merge_by_someone_else_has_its_own_three_day_reminder() {
    use tracker::RequestedAction::{Merge, Review};

    for approved in [THREE_DAYS - 3600, THREE_DAYS + 3600] {
        let db = Db::new();
        let mut store = db.store();
        wait_for_pull_request(&mut store);
        requested(&mut store, 10, Review, &["ada"], false);
        let review = wake_items(&store, Cursor::START, approved - 10);
        assert_eq!(review.items.len(), usize::from(approved > THREE_DAYS));
        requested(
            &mut store,
            approved,
            Merge,
            &["anyone who may merge"],
            false,
        );
        let early = wake_items(&store, review.cursor, approved + THREE_DAYS - 1);
        assert!(early.items.is_empty(), "start the merge wait at approval");
        let reminder = wake_items(&store, early.cursor, approved + THREE_DAYS);
        assert_eq!(
            reminder.items.len(),
            1,
            "a review reminder cannot cover a merge"
        );
        assert!(reminder.items[0].says.contains("anyone who may merge"));
    }
}

#[test]
fn changing_reviewers_and_rerunning_checks_do_not_restart_the_same_heads_wakes() {
    let db = Db::new();
    let mut store = db.store();
    wait_for_pull_request(&mut store);
    let check = |store: &mut Store, second, names: &[&str]| {
        requested(
            store,
            second,
            tracker::RequestedAction::Review,
            names,
            names.contains(&"operator"),
        );
    };
    check(&mut store, 10, &["ada"]);
    check(&mut store, 10 + THREE_DAYS * 2 / 3, &["ada", "bo"]);
    let before = wake_items(&store, Cursor::START, 9 + THREE_DAYS);
    assert!(before.items.is_empty());
    let reminder = wake_items(&store, before.cursor, 10 + THREE_DAYS);
    assert_eq!(
        reminder.items.len(),
        1,
        "adding bo must not postpone ada's reminder"
    );
    assert_eq!(reminder.items[0].kind, NewsKind::WaitingOnPeople);
    let says = &reminder.items[0].says;
    assert!(
        says.contains("ada") && !says.contains("bo"),
        "only ada has waited three days: {says}"
    );
    check(&mut store, 20 + THREE_DAYS, &["ada", "bo", "cy"]);
    check(&mut store, 30 + THREE_DAYS, &["bo", "cy"]);
    check(&mut store, 40 + THREE_DAYS, &[]);
    check(&mut store, 50 + THREE_DAYS, &["bo", "cy"]);
    let later = wake_items(&store, reminder.cursor, 60 + 2 * THREE_DAYS);
    assert!(later.items.is_empty(), "{:?}", later.items);
    check(&mut store, 70 + 2 * THREE_DAYS, &["operator", "cy"]);
    let mine = wake_items(&store, later.cursor, 70 + 2 * THREE_DAYS);
    assert_eq!(
        mine.items.len(),
        1,
        "tell the operator when first requested"
    );
    check(&mut store, 80 + 2 * THREE_DAYS, &[]);
    check(&mut store, 90 + 2 * THREE_DAYS, &["operator"]);
    assert!(
        wake_items(&store, mine.cursor, 100 + 2 * THREE_DAYS)
            .items
            .is_empty()
    );
}

#[test]
fn an_owner_probe_still_wakes_you_alongside_a_colleagues_review() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let review = add(&mut tracker, "review the fix", &[], 0);
    let claimed = claim(&mut tracker, 1);
    wait_in_session(
        &mut store,
        &claimed,
        vec![On::Probe {
            name: String::from("owner-pr"),
            arg: String::from("3@abc"),
        }],
        2,
    );
    let probe = tracker::Probe::new("owner-pr", TTL, |_| {
        Ok(tracker::Probing::WaitsFor {
            action: tracker::RequestedAction::Review,
            why: String::from("review required"),
            people: vec![String::from("reviewer")],
            you: false,
        })
    });
    tracker::Probes::new(&mut store)
        .run_due(&[probe], &|| at(3))
        .unwrap();
    let mut tracker = Tracker::new(&mut store);
    let approve = add(&mut tracker, "approve deployment", &[], 4);
    let claimed = claim(&mut tracker, 5);
    wait_in_session(
        &mut store,
        &claimed,
        vec![On::Probe {
            name: String::from("owner-deploy"),
            arg: String::from("stage"),
        }],
        6,
    );
    let told = wake_items(&store, Cursor::START, 10);
    assert_eq!(told.items.len(), 1, "{:?}", told.items);
    let item = &told.items[0];
    assert_eq!(item.kind, NewsKind::AllWaitOnTheOperator);
    assert!(
        item.says.contains(&format!("unit {approve}"))
            && !item.says.contains(&format!("unit {review}")),
        "{}",
        item.says
    );
    assert!(wake_items(&store, told.cursor, 15).items.is_empty());
}

fn question_to_post(store: &mut Store) -> tracker::Question {
    Runs::new(store)
        .up(
            &Up {
                lanes: Some(1),
                ..Up::default()
            },
            at(0),
        )
        .unwrap();
    let mut tracker = Tracker::new(store).with_issue_people(Some(tracker::IssuePeople {
        asked_by: "author".into(),
        approved_by: "reviewer".into(),
    }));
    let claimed = tracker
        .claim_outside(
            "lane-1",
            TTL,
            at(1),
            &[tracker::Outside::new(
                "github:o/r#4",
                "review the fix",
                "unit",
            )],
        )
        .unwrap()
        .unwrap();
    let question = tracker
        .add_question(
            &NewQuestion {
                title: "Which option?",
                options: &[
                    "keep=Keep::No change".parse().unwrap(),
                    "drop=Drop::Remove it".parse().unwrap(),
                ],
                asked_by: Some(tracker::AskedBy {
                    unit: claimed.unit.id,
                    attempt: claimed.attempt,
                }),
                ..NewQuestion::default()
            },
            at(2),
        )
        .unwrap();
    wait_in_session(store, &claimed, vec![On::Question(question.reference())], 3);
    question
}

fn posting_wakes(store: &Store, after: Cursor, second: i64) -> tracker::News {
    let reader = tracker::NewsReader {
        usage_limit_ended: USAGE,
        posts_questions: true,
    };
    let mut news = reader
        .read(
            store.sql().unwrap(),
            after,
            at(second) + tracker::SETTLED_AFTER,
        )
        .unwrap();
    news.items.retain(|item| item.kind.tier() == Tier::Wake);
    news
}

fn end_posting_run(store: &mut Store, second: i64) {
    let mut runs = Runs::new(store);
    let down = runs.down(Some(SignedDuration::ZERO), at(second)).unwrap();
    assert!(runs.close(&down, || at(second)).unwrap());
}

#[test]
fn an_unposted_question_wakes_once_after_six_minutes_or_when_its_run_ends() {
    for due in [2 + 6 * 60, 30] {
        let db = Db::new();
        let mut store = db.store();
        let question = question_to_post(&mut store);
        let pending = posting_wakes(&store, Cursor::START, due - 1);
        assert!(pending.items.is_empty(), "{pending:?}");
        if due == 30 {
            end_posting_run(&mut store, due);
        }
        let told = posting_wakes(&store, pending.cursor, due);
        let asked = told
            .items
            .iter()
            .find(|item| item.kind == NewsKind::QuestionAsked)
            .expect("tell the operator even when question-comments never runs");
        assert_eq!(asked.at, at(due));
        assert!(posting_wakes(&store, told.cursor, 600).items.is_empty());
        tracker::record_question_recipient(
            &mut store,
            question.id,
            "reviewer",
            "reviewer",
            at(610),
        )
        .unwrap();
        assert!(
            posting_wakes(&store, told.cursor, 620).items.is_empty(),
            "a late post must not repeat the question"
        );
    }
}

#[test]
fn a_question_open_before_the_recipient_migration_is_told_by_id_even_after_posting() {
    let db = Db::new();
    let mut store = db.store();
    let question = question_to_post(&mut store);
    let told = news(store.sql().unwrap(), Cursor::START, at(3), USAGE).unwrap();
    assert!(
        told.items
            .iter()
            .any(|item| item.kind == NewsKind::QuestionAsked)
    );
    assert!(told.cursor.at < question.created_at.as_millisecond());
    end_posting_run(&mut store, 30);
    drop(store);
    store::rewrite_as_of(&db.path, "run_mine").unwrap();
    let mut store = db.store();
    tracker::record_question_recipient(&mut store, question.id, "reviewer", "reviewer", at(40))
        .unwrap();
    let asked = |after| {
        posting_wakes(&store, after, 100)
            .items
            .iter()
            .any(|item| item.kind == NewsKind::QuestionAsked)
    };
    assert!(
        !asked(told.cursor),
        "a new posting time must not repeat an old question"
    );
    assert!(
        asked(Cursor::START),
        "still tell a reader who has not passed its id"
    );
}

#[test]
fn a_question_asked_of_a_colleague_wakes_only_once_after_three_days() {
    let db = Db::new();
    let mut store = db.store();
    let question = question_to_post(&mut store);
    let pending = posting_wakes(&store, Cursor::START, 15);
    assert!(
        pending.items.is_empty(),
        "wait for posting: {:?}",
        pending.items
    );
    assert_eq!(pending.cursor.question, question.id.0);
    assert!(
        wake_items(&store, Cursor::START, 15)
            .items
            .iter()
            .any(|item| item.kind == NewsKind::QuestionAsked),
        "tell local questions immediately in a factory that does not post"
    );
    tracker::record_question_recipient(&mut store, question.id, "reviewer", "operator", at(300))
        .unwrap();
    let before = posting_wakes(&store, pending.cursor, 300 + THREE_DAYS - 1);
    assert!(before.items.is_empty(), "{:?}", before.items);
    let reminder = posting_wakes(&store, before.cursor, 300 + THREE_DAYS);
    assert_eq!(reminder.items.len(), 1, "{:?}", reminder.items);
    let item = &reminder.items[0];
    assert_eq!(item.kind, NewsKind::WaitingOnPeople);
    assert!(item.says.contains("reviewer"), "{}", item.says);
    assert!(
        posting_wakes(&store, reminder.cursor, 301 + THREE_DAYS)
            .items
            .is_empty()
    );
    let mut messages = tracker::Messages::new(&mut store);
    let now = at(310 + THREE_DAYS);
    messages
        .record(&reminder.items, reminder.cursor, now)
        .unwrap();
    let sent = messages
        .send_next("test", tracker::Due::All, now)
        .unwrap()
        .unwrap();
    assert!(
        sent.message.options.is_empty(),
        "never offer buttons to answer someone else's question"
    );
}

#[test]
fn a_long_wait_on_a_probe_says_why_the_probe_is_not_met_yet() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    add(&mut tracker, "land the fix", &[], 0);
    let claimed = claim(&mut tracker, 1);
    let on = On::Probe {
        name: String::from("pr"),
        arg: String::from("3@abc"),
    };
    wait_in_session(&mut store, &claimed, vec![on], 2);
    let probes = [tracker::Probe::new(
        "pr",
        SignedDuration::from_mins(2),
        no_check_yet,
    )];
    tracker::Probes::new(&mut store)
        .run_due(&probes, &|| at(3))
        .unwrap();
    let later = 2 + tracker::LONG_WAIT.as_secs() + tracker::SETTLED_AFTER.as_secs() + 1;
    let told = news(store.sql().unwrap(), Cursor::START, at(later), USAGE).unwrap();
    let long = told
        .items
        .iter()
        .find(|item| item.kind == NewsKind::LongWait)
        .unwrap();
    assert!(
        long.says
            .contains("on probe:pr:3@abc \"pr\": still going (not met when checked at")
            && long.says.contains(
                ": no check has reported on pull request #3; the factory merges once one passes)"
            ),
        "{}",
        long.says
    );
}

fn hands_off(tracker: &mut Tracker<'_>, second: i64) -> (UnitId, tracker::CandidateId) {
    let claimed = claim(tracker, second);
    let (_, candidate) = tracker
        .hand_off(
            claimed.unit.id,
            claimed.attempt,
            &hand_off_of("c"),
            at(second),
        )
        .unwrap();
    (claimed.unit.id, candidate)
}

fn moves_told(store: &Store, after: Cursor, second: i64) -> Vec<tracker::NewsItem> {
    news(store.sql().unwrap(), after, at(second), USAGE)
        .unwrap()
        .items
        .into_iter()
        .filter(|item| item.kind != NewsKind::AllWaitOnTheOperator)
        .collect()
}

fn kinds_of(items: &[tracker::NewsItem]) -> Vec<NewsKind> {
    items.iter().map(|item| item.kind).collect()
}

#[test]
fn a_requeue_has_worked_at_the_first_hand_off_after_it_and_is_told_once() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = add(&mut tracker, "fix the parser", &[], 0);
    stick(&mut tracker, Cause::Harness, "it crashed", 1);
    let stuck = Cursor::now(store.sql().unwrap(), Cursor::START, at(1)).unwrap();
    let mut tracker = Tracker::new(&mut store);
    tracker
        .requeue_by_factory(id, "the crash is fixed", at(2))
        .unwrap();
    let claimed = claim(&mut tracker, 3);
    assert_eq!(
        kinds_of(&moves_told(&store, stuck, 3)),
        [],
        "a claim does not say whether the requeue worked"
    );
    let mut tracker = Tracker::new(&mut store);
    let (_, candidate) = tracker
        .hand_off(id, claimed.attempt, &hand_off_of("c"), at(4))
        .unwrap();
    let told = moves_told(&store, stuck, 5);
    assert_eq!(kinds_of(&told), [NewsKind::RequeueWorked]);
    assert_eq!(told[0].kind.tier(), Tier::Summary);
    assert_eq!((told[0].unit, told[0].at), (Some(id), at(4)));
    assert_eq!(
        told[0].says,
        format!(
            "handed off after factory requeued it at {} (\"the crash is fixed\")",
            at(2)
        )
    );
    let handed = Cursor::now(store.sql().unwrap(), stuck, at(5)).unwrap();
    let mut tracker = Tracker::new(&mut store);
    let takes = LanderTakes::Every;
    tracker.take(at(6), None, &takes).unwrap().unwrap();
    tracker
        .refuse(id, candidate, &json!({}), "the tests fail", at(7))
        .unwrap();
    let (_, candidate) = hands_off(&mut tracker, 8);
    tracker.take(at(9), None, &takes).unwrap().unwrap();
    tracker.land(id, candidate, "abc123", at(10)).unwrap();
    assert_eq!(
        kinds_of(&moves_told(&store, handed, 11)),
        [NewsKind::Refused, NewsKind::Landed]
    );
}

#[test]
fn a_requeue_has_worked_when_the_unit_finishes_or_lands_through_its_pull_request() {
    for (landed, kind, did) in [
        (
            false,
            NewsKind::Finished,
            "finished after the operator requeued",
        ),
        (
            true,
            NewsKind::Landed,
            "landed def456 after the operator requeued",
        ),
    ] {
        let db = Db::new();
        let mut store = db.store();
        let mut tracker = Tracker::new(&mut store);
        let id = add(&mut tracker, "merge it", &[], 0);
        stick(&mut tracker, Cause::Harness, "it crashed", 1);
        let stuck = Cursor::now(store.sql().unwrap(), Cursor::START, at(1)).unwrap();
        let mut tracker = Tracker::new(&mut store);
        tracker.requeue(id, "", at(2)).unwrap();
        let claimed = claim(&mut tracker, 3);
        if landed {
            ended_effect(
                &mut store,
                id,
                claimed.attempt,
                tracker::PULL_REQUEST_LANDED_STEP,
                &json!({ "commit": "def456" }).to_string(),
                "{}",
                3,
            );
        }
        Tracker::new(&mut store)
            .finish(id, claimed.attempt, "done", at(4))
            .unwrap();
        let told = moves_told(&store, stuck, 5);
        assert_eq!(kinds_of(&told), [kind, NewsKind::RequeueWorked]);
        assert!(told[1].says.starts_with(did), "{}", told[1].says);
    }
}

#[test]
fn a_requeue_of_a_unit_at_work_was_for_no_stick_so_news_tells_neither_that_it_worked_nor_failed() {
    for sticks in [true, false] {
        let db = Db::new();
        let mut store = db.store();
        let mut tracker = Tracker::new(&mut store);
        let id = add(&mut tracker, "fix the parser", &[], 0);
        let claimed = claim(&mut tracker, 1);
        tracker.requeue(id, "look at the lexer", at(2)).unwrap();
        tracker
            .release(id, claimed.attempt, "stopped", at(3))
            .unwrap();
        let requeued = Cursor::now(store.sql().unwrap(), Cursor::START, at(3)).unwrap();
        let mut tracker = Tracker::new(&mut store);
        let kind = if sticks {
            stick(&mut tracker, Cause::Unclassified, "it is ambiguous", 4);
            NewsKind::UnitStuck
        } else {
            let claimed = claim(&mut tracker, 4);
            tracker.finish(id, claimed.attempt, "", at(5)).unwrap();
            NewsKind::Finished
        };
        assert_eq!(kinds_of(&moves_told(&store, requeued, 6)), [kind]);
    }
}

#[test]
fn a_unit_stuck_after_a_requeue_is_stuck_again_only_for_the_cause_it_had_before() {
    for (cause, kind) in [
        (Cause::Harness, NewsKind::StuckAgain),
        (Cause::StopTime, NewsKind::UnitStuck),
        (Cause::Named("harness".into()), NewsKind::UnitStuck),
    ] {
        let db = Db::new();
        let mut store = db.store();
        let mut tracker = Tracker::new(&mut store);
        let id = add(&mut tracker, "fix the parser", &[], 0);
        stick(&mut tracker, Cause::Harness, "it crashed", 1);
        let stuck = Cursor::now(store.sql().unwrap(), Cursor::START, at(1)).unwrap();
        let mut tracker = Tracker::new(&mut store);
        tracker.requeue(id, "the crash is fixed", at(2)).unwrap();
        stick(&mut tracker, cause.clone(), "it stopped", 3);
        let told = moves_told(&store, stuck, 4);
        assert_eq!(kinds_of(&told), [kind], "{cause}");
        assert_eq!(kind.tier(), Tier::Wake);
        if kind == NewsKind::StuckAgain {
            assert_eq!((told[0].unit, &told[0].cause), (Some(id), &Some(cause)));
            assert_eq!(
                told[0].requeued,
                Some(tracker::Requeued {
                    actor: OWNER_ACTOR.to_owned(),
                    at: at(2),
                    note: String::from("the crash is fixed"),
                })
            );
            assert_eq!(
                told[0].says,
                format!(
                    "stuck again for the same cause, harness, after the operator requeued it at {} (\"the crash is fixed\"): it stopped",
                    at(2)
                )
            );
        }
        let mut tracker = Tracker::new(&mut store);
        tracker.park(id, "", at(5)).unwrap();
        tracker.unpark(id, "", at(6)).unwrap();
        let unparked = Cursor::now(store.sql().unwrap(), stuck, at(6)).unwrap();
        hands_off(&mut Tracker::new(&mut store), 7);
        assert_eq!(
            kinds_of(&moves_told(&store, unparked, 8)),
            [],
            "the requeue had already failed when the unit got stuck"
        );
    }
}

#[test]
fn what_became_of_each_requeue_reads_the_same_wherever_the_window_is_split() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = add(&mut tracker, "fix the parser", &[], 0);
    stick(&mut tracker, Cause::Harness, "one", 1);
    tracker.requeue(id, "first try", at(2)).unwrap();
    stick(&mut tracker, Cause::Harness, "two", 3);
    tracker.requeue(id, "second try", at(4)).unwrap();
    hands_off(&mut tracker, 5);
    let whole = moves_told(&store, Cursor::START, 20);
    assert_eq!(
        kinds_of(&whole),
        [
            NewsKind::UnitStuck,
            NewsKind::StuckAgain,
            NewsKind::RequeueWorked
        ]
    );
    for second in 1..=6 {
        let split = Cursor::before(store.sql().unwrap(), at(second)).unwrap();
        let later = moves_told(&store, split, 20);
        let earlier: Vec<_> = whole
            .iter()
            .filter(|item| item.at < at(second))
            .cloned()
            .collect();
        assert_eq!([earlier, later].concat(), whole, "split at {second}");
    }
}

const LATER: i64 = 10_000;

fn up_to(store: &Store, after: Cursor, second: i64) -> tracker::News {
    news_up_to(store, after, at(second), at(LATER), USAGE).unwrap()
}

fn told(items: &[tracker::NewsItem]) -> Vec<(NewsKind, &str)> {
    items
        .iter()
        .map(|item| (item.kind, item.says.as_str()))
        .collect()
}

fn gate_base_fails(store: &mut Store, unit: UnitId, base: &str, second: i64) {
    ended_effect(
        store,
        unit,
        1,
        tracker::GATE_BASE_STEP,
        &json!({ "check": "tests" }).to_string(),
        &json!({ "base": base, "known": { "verdict": "fail" } }).to_string(),
        second,
    );
}

fn tests_pass(store: &mut Store, unit: UnitId, commit: &str, second: i64) {
    ended_effect(
        store,
        unit,
        1,
        "check",
        &json!({ "name": "tests", "commit": commit }).to_string(),
        &json!({ "check": "tests", "verdict": "pass" }).to_string(),
        second,
    );
}

fn answer(store: &mut Store, name: &str, second: i64) {
    Tracker::new(store)
        .answer(
            &QuestionRef::Name(name.to_owned()),
            None,
            "the staging one",
            at(second),
        )
        .unwrap();
}

#[test]
fn a_question_answered_later_is_in_the_news_up_to_a_time_before_its_answer() {
    let db = Db::new();
    let mut store = db.store();
    ask(
        &mut Tracker::new(&mut store),
        "deploy-key",
        "Which deploy key?",
        10,
    );
    answer(&mut store, "deploy-key", 30);
    let asked = [(
        NewsKind::QuestionAsked,
        "q:deploy-key \"Which deploy key?\" is asked, and 0 units wait on it",
    )];
    assert_eq!(told(&up_to(&store, Cursor::START, 10).items), []);
    assert_eq!(told(&up_to(&store, Cursor::START, 20).items), asked);
    assert_eq!(told(&up_to(&store, Cursor::START, 30).items), asked);
    assert_eq!(told(&up_to(&store, Cursor::START, 31).items), []);
    assert_eq!(kinds(&store, Cursor::START, LATER), []);
}

#[test]
fn a_red_base_mended_later_is_broken_up_to_a_time_before_the_mend() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = add(&mut tracker, "meet a red base", &[], 1);
    claim(&mut tracker, 1);
    gate_base_fails(&mut store, id, "b1", 10);
    tests_pass(&mut store, id, "b2", 30);
    let broken = |news: tracker::News| -> Vec<Option<String>> {
        news.items
            .into_iter()
            .filter(|item| item.kind == NewsKind::BranchBroken)
            .map(|item| item.commit)
            .collect()
    };
    assert_eq!(
        broken(up_to(&store, Cursor::START, 20)),
        [Some(String::from("b1"))]
    );
    assert_eq!(broken(up_to(&store, Cursor::START, 40)), []);
}

type Step = fn(&mut Store, i64);

const A_RUN: [Step; 19] = [
    |store, second| {
        let up = Up {
            lanes: Some(2),
            ..Up::default()
        };
        Runs::new(store).up(&up, at(second)).unwrap();
    },
    |store, second| {
        let mut tracker = Tracker::new(store);
        let key = ask(&mut tracker, "deploy-key", "Which deploy key?", second);
        add(&mut tracker, "deploy staging", &[key], second);
    },
    |store, second| {
        let mut tracker = Tracker::new(store);
        add(&mut tracker, "rename the module", &[], second);
        claim(&mut tracker, second);
    },
    |store, second| gate_base_fails(store, UnitId(2), "b1", second),
    |store, second| {
        Tracker::new(store)
            .escalate(UnitId(2), 1, "the grammar is ambiguous", at(second))
            .unwrap();
    },
    |store, second| {
        Tracker::new(store)
            .requeue(UnitId(2), "use the new grammar", at(second))
            .unwrap();
    },
    |store, second| {
        let mut tracker = Tracker::new(store);
        let on = ask(&mut tracker, "which-name", "Which name?", second);
        let claimed = claim(&mut tracker, second);
        wait_in_session(store, &claimed, vec![on], second);
    },
    |store, second| answer(store, "which-name", second),
    |store, second| {
        let resumed = Tracker::new(store)
            .resume("lane-1", TTL, at(second))
            .unwrap();
        assert!(
            matches!(resumed, tracker::Resume::Resumed(_)),
            "{resumed:?}"
        );
        store
            .sql()
            .unwrap()
            .execute(
                "UPDATE effect SET result = '{}', ended_at = ?1 WHERE kind = 'wait'",
                [at(second).as_millisecond()],
            )
            .unwrap();
        Tracker::new(store)
            .finish(UnitId(2), 2, "renamed", at(second))
            .unwrap();
    },
    |store, second| tests_pass(store, UnitId(2), "b2", second),
    |store, second| {
        handed(&mut Tracker::new(store), "wait out the break", second);
    },
    |store, second| {
        let mut tracker = Tracker::new(store);
        let taken = tracker
            .take(at(second), None, &LanderTakes::Every)
            .unwrap()
            .unwrap();
        tracker
            .put_back(
                taken.unit.id,
                taken.candidate.id,
                &json!({}),
                "the branch moved 3 times",
                at(second),
            )
            .unwrap();
    },
    |store, second| {
        let taken = Tracker::new(store)
            .take(at(second), None, &LanderTakes::Every)
            .unwrap()
            .unwrap();
        rebased_onto(store, taken.unit.id, 1, "t1", second);
        Tracker::new(store)
            .put_back_on_broken_base(
                taken.unit.id,
                taken.candidate.id,
                "t1",
                "broken at t1",
                at(second),
            )
            .unwrap();
    },
    |store, second| {
        let run = Runs::new(store).open_run().unwrap().unwrap().id;
        Runs::new(store)
            .leave_down(run, 1, "it died twice", || at(second))
            .unwrap();
    },
    |store, second| answer(store, "deploy-key", second),
    |store, second| {
        let mut tracker = Tracker::new(store);
        let claimed = claim(&mut tracker, second);
        tracker
            .release(claimed.unit.id, claimed.attempt, "not now", at(second))
            .unwrap();
    },
    |store, second| {
        let mut tracker = Tracker::new(store);
        let taken = tracker
            .take(at(second), Some("t2"), &LanderTakes::Every)
            .unwrap()
            .unwrap();
        tracker
            .land(taken.unit.id, taken.candidate.id, "t3", at(second))
            .unwrap();
    },
    |store, second| {
        Tracker::new(store)
            .drop_unit(UnitId(1), "not needed", at(second))
            .unwrap();
    },
    |store, second| {
        let down = Runs::new(store)
            .down(Some(jiff::SignedDuration::ZERO), at(second))
            .unwrap();
        assert!(Runs::new(store).close(&down, || at(second)).unwrap());
    },
];

fn live_a_run(store: &mut Store) -> Vec<(i64, Vec<tracker::NewsItem>)> {
    (0..)
        .map(|step| step * 10)
        .zip(A_RUN)
        .map(|(second, step)| {
            step(store, second);
            let read = news(store.sql().unwrap(), Cursor::START, at(second + 9), USAGE).unwrap();
            (second + 4, read.items)
        })
        .collect()
}

#[test]
fn news_up_to_each_moment_of_a_finished_run_is_what_a_reader_was_given_then() {
    let db = Db::new();
    let mut store = db.store();
    let lived = live_a_run(&mut store);
    let every: std::collections::BTreeSet<NewsKind> = lived
        .iter()
        .flat_map(|(_, items)| items.iter().map(|item| item.kind))
        .collect();
    for kind in [
        NewsKind::QuestionAsked,
        NewsKind::UnitStuck,
        NewsKind::BranchBroken,
        NewsKind::LaneLeftDown,
        NewsKind::RunEnded,
        NewsKind::AllWaitOnTheOperator,
        NewsKind::Landed,
        NewsKind::BranchMended,
        NewsKind::RequeueWorked,
    ] {
        assert!(every.contains(&kind), "the run never told {kind}");
    }
    for (second, items) in lived {
        assert_eq!(
            up_to(&store, Cursor::START, second).items,
            items,
            "up to second {second}"
        );
    }
}

#[test]
fn reading_up_to_one_time_and_on_to_a_later_one_gives_the_items_of_one_reading() {
    let db = Db::new();
    let mut store = db.store();
    let moments: Vec<i64> = live_a_run(&mut store)
        .into_iter()
        .map(|(second, _)| second)
        .collect();
    let later = *moments.last().unwrap();
    let whole = up_to(&store, Cursor::START, later);
    let had_ended_by_the_later = |item: &tracker::NewsItem| {
        item.kind == NewsKind::AllWaitOnTheOperator
            || item.kind == NewsKind::QuestionAsked
            || item.commit.as_deref() == Some("b1")
    };
    for between in moments {
        let first = up_to(&store, Cursor::START, between);
        let rest = up_to(&store, first.cursor, later);
        let mut joined = first.items;
        joined.retain(|item| !had_ended_by_the_later(item));
        joined.extend(rest.items);
        assert_eq!(joined, whole.items, "split at second {between}");
        assert_eq!(rest.cursor, whole.cursor);
    }
}

#[test]
fn a_question_and_a_break_that_still_stand_are_told_once_across_two_readings() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = add(&mut tracker, "meet a red base", &[], 1);
    claim(&mut tracker, 1);
    ask(&mut tracker, "first", "First?", 10);
    gate_base_fails(&mut store, id, "b1", 11);
    ask(&mut Tracker::new(&mut store), "second", "Second?", 30);
    answer(&mut store, "first", 50);
    answer(&mut store, "second", 51);
    tests_pass(&mut store, id, "b2", 52);
    let whole = up_to(&store, Cursor::START, 40);
    assert_eq!(whole.items.len(), 3, "{:?}", whole.items);
    let first = up_to(&store, Cursor::START, 20);
    let rest = up_to(&store, first.cursor, 40);
    assert_eq!([first.items, rest.items].concat(), whole.items);
    assert_eq!(rest.cursor, whole.cursor);
}

#[test]
fn a_lane_brought_back_by_a_later_up_is_listed_as_not_as_of_then() {
    let db = Db::new();
    let mut store = db.store();
    let up = Up {
        lanes: Some(2),
        ..Up::default()
    };
    let run = Runs::new(&mut store).up(&up, at(0)).unwrap().run.id;
    Runs::new(&mut store)
        .leave_down(run, 1, "it died twice", || at(10))
        .unwrap();
    let kept = [tracker::NotAsOf::UnitsWaiting];
    assert_eq!(up_to(&store, Cursor::START, 20).not_as_of, kept);
    Runs::new(&mut store).up(&up, at(30)).unwrap();
    let read = up_to(&store, Cursor::START, 20);
    assert_eq!(read.items, []);
    assert_eq!(
        read.not_as_of,
        [
            tracker::NotAsOf::LaneLeftDown {
                run,
                lane: String::from("lane-1"),
                at: at(10),
                why: String::from("it died twice"),
            },
            tracker::NotAsOf::UnitsWaiting,
        ]
    );
    assert_eq!(up_to(&store, Cursor::START, 10).not_as_of, kept);
    assert_eq!(up_to(&store, read.cursor, 40).not_as_of, kept);
    assert_eq!(up_to(&store, Cursor::START, 30).not_as_of, read.not_as_of);
    assert_eq!(up_to(&store, Cursor::START, 40).not_as_of, kept);
}

#[test]
fn a_lane_the_keeper_tried_again_is_not_as_of_then_only_while_it_was_down() {
    let db = Db::new();
    let mut store = db.store();
    let up = Up {
        lanes: Some(2),
        ..Up::default()
    };
    let run = Runs::new(&mut store).up(&up, at(0)).unwrap().run.id;
    for (down, retry) in [(10, 30), (50, 70)] {
        let mut runs = Runs::new(&mut store);
        runs.leave_down(run, 1, "it died twice", || at(down))
            .unwrap();
        assert!(runs.try_again(run, 1, at(retry)).unwrap());
    }
    let left_down = |second: i64| -> Vec<Timestamp> {
        up_to(&store, Cursor::START, second)
            .not_as_of
            .into_iter()
            .filter_map(|not| match not {
                tracker::NotAsOf::LaneLeftDown { at, .. } => Some(at),
                _ => None,
            })
            .collect()
    };
    assert_eq!(left_down(20), [at(10)]);
    assert_eq!(left_down(40), []);
    assert_eq!(left_down(60), [at(50)]);
    assert_eq!(left_down(80), []);
    let mut store = db.store();
    let mut runs = Runs::new(&mut store);
    runs.leave_down(run, 1, "it died twice", || at(90)).unwrap();
    let lane = std::collections::BTreeMap::from([(1, String::from("lane-1"))]);
    runs.restart(run, &lane, at(110)).unwrap();
    let left_down = |second: i64| {
        let news = up_to(&store, Cursor::START, second);
        let is_down = |not: &tracker::NotAsOf| matches!(not, tracker::NotAsOf::LaneLeftDown { at: down, .. } if *down == at(90));
        news.not_as_of.iter().any(is_down)
    };
    assert!(left_down(100));
    assert!(!left_down(120), "a restart brings it back");
}

#[test]
fn a_long_wait_on_a_probe_checked_again_later_says_its_earlier_check_is_not_kept() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = add(&mut tracker, "land the fix", &[], 0);
    let claimed = claim(&mut tracker, 1);
    let on = On::Probe {
        name: String::from("pr"),
        arg: String::from("3@abc"),
    };
    wait_in_session(&mut store, &claimed, vec![on], 2);
    let probes = [tracker::Probe::new(
        "pr",
        SignedDuration::from_mins(2),
        no_check_yet,
    )];
    let check = |store: &mut Store, second: i64| {
        let ran = tracker::Probes::new(store)
            .run_due(&probes, &|| at(second))
            .unwrap();
        assert_eq!(ran.len(), 1);
    };
    let long_wait = |store: &Store, second: i64| -> (String, Vec<tracker::NotAsOf>) {
        let read = up_to(store, Cursor::START, second);
        let long = read
            .items
            .into_iter()
            .find(|item| item.kind == NewsKind::LongWait)
            .unwrap();
        (long.says, read.not_as_of)
    };
    let upto = 2 + tracker::LONG_WAIT.as_secs() + 10;
    check(&mut store, 3);
    let (kept, not_as_of) = long_wait(&store, upto);
    assert!(kept.contains("not met when checked at"), "{kept}");
    assert_eq!(not_as_of, [tracker::NotAsOf::UnitsWaiting]);
    check(&mut store, upto + 60);
    let (lost, not_as_of) = long_wait(&store, upto);
    assert!(!lost.contains("not checked yet"), "{lost}");
    assert!(
        lost.contains(&format!(
            "on probe:pr:3@abc \"pr\": still going (whether it had been checked by then, and what it said, is not kept, as it was checked later, at {})",
            at(upto + 60)
        )),
        "{lost}"
    );
    assert_eq!(
        not_as_of,
        [
            tracker::NotAsOf::ProbeCheck {
                unit: id,
                probe: String::from("pr"),
                arg: String::from("3@abc"),
                checked_at: at(upto + 60),
            },
            tracker::NotAsOf::UnitsWaiting,
        ]
    );
    assert_eq!(
        up_to(&store, Cursor::START, 20).not_as_of,
        [tracker::NotAsOf::UnitsWaiting],
        "no long wait is told yet, so nothing told depends on the lost check"
    );
}

#[test]
fn news_up_to_a_time_not_yet_settled_is_refused_and_leaves_the_plain_news_alone() {
    let db = Db::new();
    let mut store = db.store();
    ask(&mut Tracker::new(&mut store), "which", "Which way?", 1);
    let error = news_up_to(&store, Cursor::START, at(16), at(20), USAGE).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("give a time at least 5 seconds before now"),
        "{error}"
    );
    answer(&mut store, "which", 8);
    assert_eq!(up_to(&store, Cursor::START, 5).items.len(), 1);
    assert_eq!(kinds(&store, Cursor::START, 20), []);
}

fn all_wait(news: &tracker::News) -> bool {
    news.items
        .iter()
        .any(|item| item.kind == NewsKind::AllWaitOnTheOperator)
}

#[test]
fn an_ordinary_put_back_before_a_broken_base_leaves_the_unit_moving_as_of_then() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let (other, other_candidate) = handed(&mut tracker, "meet the red base first", 0);
    tracker
        .take(at(1), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    rebased_onto(&mut store, other, 1, "t0", 1);
    let mut tracker = Tracker::new(&mut store);
    tracker
        .put_back_on_broken_base(other, other_candidate, "t0", "broken at t0", at(1))
        .unwrap();
    let (id, candidate) = handed(&mut tracker, "land me", 2);
    let taken = tracker
        .take(at(10), Some("t0"), &LanderTakes::Every)
        .unwrap()
        .unwrap();
    assert_eq!(taken.unit.id, id);
    ended_effect(
        &mut store,
        id,
        1,
        "rebase",
        "{}",
        &json!({ "rebase": "onto", "head": "h", "onto": "t0", "changed": true }).to_string(),
        10,
    );
    let mut tracker = Tracker::new(&mut store);
    tracker
        .put_back(
            id,
            candidate,
            &json!({}),
            "the branch moved 3 times",
            at(10),
        )
        .unwrap();
    assert!(!kinds(&store, Cursor::START, 20).contains(&NewsKind::AllWaitOnTheOperator));
    let mut tracker = Tracker::new(&mut store);
    let taken = tracker
        .take(at(30), Some("t0"), &LanderTakes::Every)
        .unwrap()
        .unwrap();
    assert_eq!(taken.unit.id, id);
    rebased_onto(&mut store, id, 1, "t1", 30);
    Tracker::new(&mut store)
        .put_back_on_broken_base(id, candidate, "t1", "broken at t1", at(30))
        .unwrap();
    assert!(!all_wait(&up_to(&store, Cursor::START, 20)));
    assert!(all_wait(&up_to(&store, Cursor::START, 40)));
}

#[test]
fn a_draft_that_failed_to_close_later_leaves_its_unit_claimable_as_of_then() {
    let db = Db::new();
    let mut store = db.store();
    let id = add(&mut Tracker::new(&mut store), "take the issue", &[], 1);
    assert!(!kinds(&store, Cursor::START, 20).contains(&NewsKind::AllWaitOnTheOperator));
    let mut tracker = Tracker::new(&mut store);
    let claimed = claim(&mut tracker, 30);
    tracker
        .release(id, claimed.attempt, "not now", at(31))
        .unwrap();
    let sql = store.sql().unwrap();
    sql.execute(
        "INSERT INTO fence (unit, repo, issue, claim, at) VALUES (?1, 'o/r', 3, printf('%040d', 1), ?2)",
        [id.0, at(30).as_millisecond()],
    )
    .unwrap();
    sql.execute(
        "INSERT INTO draft_close (unit, claim, pull_request, url, note, retry_after)
         VALUES (?1, printf('%040d', 1), 4, 'https://github.test/o/r/pull/4', 'not now', ?2)",
        [id.0, at(31).as_millisecond()],
    )
    .unwrap();
    let before = up_to(&store, Cursor::START, 20);
    assert!(!all_wait(&before), "{:?}", before.items);
    assert_eq!(before.not_as_of, [tracker::NotAsOf::UnitsWaiting]);
    let after = up_to(&store, Cursor::START, 40);
    assert!(all_wait(&after), "{:?}", after.items);
    assert_eq!(
        after.not_as_of,
        [
            tracker::NotAsOf::UnitsWaiting,
            tracker::NotAsOf::DraftClose { units: vec![id] },
        ]
    );
    for not in &after.not_as_of {
        assert!(
            not.to_string()
                .contains("every unit left waits for a person to act"),
            "a reader is told the wake itself may be wrong: {not}"
        );
    }
}

#[test]
fn a_refused_sign_in_is_told_once_however_many_lanes_units_and_tries_it_holds() {
    let db = Db::new();
    let mut store = db.store();
    let refused = |since: i64, words: &str| {
        format!(
            "claude: {} since {} ({words})",
            tracker::SIGN_IN_REFUSED,
            at(since)
        )
    };
    let mut pause = |lane: &str, until: i64, why: &str, second: i64| {
        tracker::LaneWaits::new(&mut store)
            .paused_for_usage(lane, at(until), why, || at(second))
            .unwrap();
    };
    pause("lane-1", 70, &refused(5, "no token"), 10);
    pause("lane-2", 70, &refused(5, "no token"), 11);
    pause("lane-1", 200, &refused(5, "403 (Cloudflare)"), 71);
    pause("lane-2", 200, &refused(5, "403 (Cloudflare)"), 72);
    pause("lane-1", 1060, &refused(1000, "no token"), 1001);
    let mut tracker = Tracker::new(&mut store);
    for title in ["one", "two"] {
        let unit = add(&mut tracker, title, &[], 12);
        let claimed = claim(&mut tracker, 13);
        assert_eq!(claimed.unit.id, unit);
        tracker
            .release_with_cause(
                unit,
                claimed.attempt,
                "the sign-in",
                Cause::ProviderSignIn,
                at(14),
            )
            .unwrap();
        tracker.park(unit, "out of the way", at(15)).unwrap();
    }
    let told = |after: Cursor, second: i64| {
        let news = news(store.sql().unwrap(), after, at(second), USAGE).unwrap();
        let said: Vec<(NewsKind, String)> = news
            .items
            .into_iter()
            .filter(|item| item.kind != NewsKind::AllWaitOnTheOperator)
            .map(|item| (item.kind, item.says))
            .collect();
        (said, news.cursor)
    };
    let first = (NewsKind::SignInRefused, refused(5, "no token"));
    let (seen, cursor) = told(Cursor::START, 30);
    assert_eq!(seen, std::slice::from_ref(&first));
    let (seen, cursor) = told(cursor, 500);
    assert_eq!(seen, [], "the same refusal is not told at each try");
    let second = (NewsKind::SignInRefused, refused(1000, "no token"));
    assert_eq!(told(cursor, 2000).0, std::slice::from_ref(&second));
    assert_eq!(told(Cursor::START, 2000).0, [first, second]);
}

#[test]
fn a_lane_that_pauses_again_until_the_same_time_for_the_same_reason_is_told_once() {
    let db = Db::new();
    let mut store = db.store();
    let why = "claude: the plan refused sessions for the week";
    let mut pause = |lane: &str, until: i64, second: i64| {
        let mut waits = tracker::LaneWaits::new(&mut store);
        waits
            .end(lane, tracker::WaitsOn::Usage, || at(second))
            .unwrap();
        waits
            .paused_for_usage(lane, at(until), why, || at(second))
            .unwrap();
    };
    pause("lane-1", 90_000, 10);
    pause("lane-1", 90_000, 3700);
    pause("lane-2", 90_000, 3800);
    pause("lane-1", 180_000, 7400);
    let told = |after: Cursor, second: i64| {
        let news = news(store.sql().unwrap(), after, at(second), USAGE).unwrap();
        let said: Vec<_> = news
            .items
            .into_iter()
            .filter(|item| item.kind == NewsKind::UsagePause)
            .map(|item| (item.lanes.unwrap(), item.until.unwrap()))
            .collect();
        (said, news.cursor)
    };
    let of = |lane: &str, until: i64| (vec![String::from(lane)], at(until));
    let (said, cursor) = told(Cursor::START, 20);
    assert_eq!(said, [of("lane-1", 90_000)]);
    let (said, cursor) = told(cursor, 3750);
    assert_eq!(said, [], "the same pause is not told after each try");
    let (said, cursor) = told(cursor, 3900);
    assert_eq!(said, [of("lane-2", 90_000)]);
    assert_eq!(told(cursor, 7500).0, [of("lane-1", 180_000)]);
}

#[test]
fn news_up_to_a_time_tells_a_stall_in_landing_that_has_ended_since_and_only_then() {
    let db = Db::new();
    let mut store = db.store();
    let run = Runs::new(&mut store)
        .up(
            &Up {
                lanes: Some(1),
                ..Up::default()
            },
            at(0),
        )
        .unwrap()
        .run
        .id;
    let stalled = StalledLanding {
        since: at(5),
        says: String::from("none has landed"),
    };
    let mut watch = LandingWatch::new(&mut store);
    assert!(watch.stall(run, &stalled, at(10)).unwrap());
    assert!(!watch.stall(run, &stalled, at(11)).unwrap());
    assert!(watch.resume(run, "a pull request landed", at(20)).unwrap());
    assert!(!watch.resume(run, "a pull request landed", at(21)).unwrap());
    assert_eq!(
        stalled_landing(store.sql().unwrap(), run).unwrap(),
        None,
        "it is over"
    );
    let told = |upto| -> Vec<(NewsKind, Timestamp, Option<tracker::RunId>)> {
        up_to(&store, Cursor::START, upto)
            .items
            .into_iter()
            .map(|item| (item.kind, item.at, item.run))
            .collect()
    };
    assert_eq!(told(10), []);
    assert_eq!(told(15), [(NewsKind::LandingStalled, at(10), Some(run))]);
    assert_eq!(told(21), []);
}
