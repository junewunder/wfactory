use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, VirtualClock};
use serde_json::json;
use store::Store;
use tracker::{
    BranchTurns, BuildWait, Cursor, HandOff, LaneWaits, NewQuestion, NewUnit, NewsKind, On, Only,
    QuestionRef, RoomWait, Runs, Tier, Tracker, TurnAsked, UnitId, Up, WaitInput,
};
use uuid::Uuid;

use super::{Landers, NEWS_POLL, read_news, read_news_up_to, status, wait_for_news};

mod failing_keepers;
mod kept_wishes;
mod no_lander;
mod page;
mod sessions;
mod slow_manager;
mod stuck_checks;

fn at_8_percent(plans: &[lane::Plan]) -> impl Iterator<Item = lane::PlanWithLevel> {
    plans.iter().map(|plan| lane::PlanWithLevel {
        plan: *plan,
        level: 8.into(),
    })
}

const NO_SCOPES: Landers<'static> = Landers {
    branch: "main",
    scopes: None,
    landing_limit: lane::LANDING_LIMIT,
    fetched_base: None,
};
const TTL: SignedDuration = SignedDuration::from_hours(2);
const WAIT: SignedDuration = SignedDuration::from_mins(5);
const LONG_ENOUGH_TO_SEE_OLD_NEWS: SignedDuration = SignedDuration::from_secs(30);

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

struct Db {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

impl Db {
    fn new() -> Db {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        Db { _dir: dir, path }
    }

    fn store(&self) -> Store {
        open(&self.path)
    }
}

fn open(path: &Path) -> Store {
    crate::commands::open_a_store_of_a_test(path, Uuid::from_u128(1))
}

fn add(store: &mut Store, title: &str, needs: &[On], second: i64) -> UnitId {
    Tracker::new(store)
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

fn claim(store: &mut Store, second: i64) -> tracker::Claim {
    match Tracker::new(store)
        .claim("lane-1", TTL, at(second))
        .unwrap()
    {
        Ok(claim) => claim,
        Err(wait) => panic!("nothing to claim: {wait}"),
    }
}

fn ask(store: &mut Store, name: &str, title: &str, second: i64) -> On {
    Tracker::new(store)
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

fn up(store: &mut Store, second: i64) -> tracker::Run {
    Runs::new(store)
        .up(
            &Up {
                lanes: Some(1),
                ..Up::default()
            },
            at(second),
        )
        .unwrap()
        .run
}

fn stick(store: &mut Store, title: &str, second: i64) -> UnitId {
    let id = add(store, title, &[], second);
    let claimed = claim(store, second);
    assert_eq!(claimed.unit.id, id);
    Tracker::new(store)
        .escalate(id, claimed.attempt, "the grammar is ambiguous", at(second))
        .unwrap();
    id
}

fn break_the_branch(store: &mut Store, second: i64) -> UnitId {
    let id = add(store, "meet a broken branch", &[], second);
    let claimed = claim(store, second);
    assert_eq!(claimed.unit.id, id);
    let mut tracker = Tracker::new(store);
    let (_, candidate) = tracker
        .hand_off(
            id,
            claimed.attempt,
            &HandOff {
                commit: String::from("c1"),
                base: String::from("t0"),
                checked: json!({ "commit": "c1", "checks": ["tests"] }),
                checks: json!([{ "name": "tests" }]),
                scope: None,
            },
            at(second),
        )
        .unwrap();
    tracker
        .take(at(second), None, &tracker::LanderTakes::Every)
        .unwrap()
        .unwrap();
    let sql = store.sql().unwrap();
    sql.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
         VALUES (?1, ?2, 99, 'rebase', '{}', ?3)",
        rusqlite::params![id.0, claimed.attempt, at(second).as_millisecond()],
    )
    .unwrap();
    sql.execute(
        "UPDATE effect SET result = '{\"rebase\":\"onto\",\"head\":\"h\",\"onto\":\"t1\",\"changed\":true}', ended_at = started_at
         WHERE unit = ?1 AND seq = 99",
        rusqlite::params![id.0],
    )
    .unwrap();
    sql.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
         VALUES (?1, ?2, 100, 'check', '{\"name\":\"tests\",\"commit\":\"t1\"}', ?3)",
        rusqlite::params![id.0, claimed.attempt, at(second).as_millisecond()],
    )
    .unwrap();
    sql.execute(
        "UPDATE effect SET result = '{\"check\":\"tests\",\"verdict\":\"fail\"}', ended_at = started_at
         WHERE unit = ?1 AND seq = 100",
        rusqlite::params![id.0],
    )
    .unwrap();
    Tracker::new(store)
        .put_back_on_broken_base(id, candidate, "t1", "tests fails at t1 too", at(second))
        .unwrap();
    id
}

fn land(store: &mut Store, title: &str, second: i64) -> UnitId {
    let id = add(store, title, &[], second);
    let claimed = claim(store, second);
    assert_eq!(claimed.unit.id, id);
    let mut tracker = Tracker::new(store);
    let (_, candidate) = tracker
        .hand_off(
            id,
            claimed.attempt,
            &HandOff {
                commit: String::from("c2"),
                base: String::from("t0"),
                checked: json!({ "commit": "c2", "checks": ["tests"] }),
                checks: json!([{ "name": "tests" }]),
                scope: None,
            },
            at(second),
        )
        .unwrap();
    let taken = tracker
        .take(at(second), None, &tracker::LanderTakes::Every)
        .unwrap()
        .unwrap();
    assert_eq!(taken.unit.id, id);
    tracker.land(id, candidate, "abc123", at(second)).unwrap();
    id
}

fn wait_in_session(store: &mut Store, title: &str, on: Vec<On>, second: i64) -> UnitId {
    let id = add(store, title, &[], second);
    let claimed = claim(store, second);
    assert_eq!(claimed.unit.id, id);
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
            rusqlite::params![claimed.unit.id.0, claimed.attempt, input, at(second).as_millisecond()],
        )
        .unwrap();
    Tracker::new(store)
        .suspend(claimed.unit.id, claimed.attempt, "waits", at(second))
        .unwrap();
    claimed.unit.id
}

fn ready_to_land(
    store: &mut Store,
    title: &str,
    scope: Option<&str>,
    second: i64,
) -> (UnitId, tracker::CandidateId) {
    let id = add(store, title, &[], second);
    let claimed = match Tracker::new(store)
        .claim("lane-2", TTL, at(second))
        .unwrap()
    {
        Ok(claim) => claim,
        Err(wait) => panic!("nothing to claim: {wait}"),
    };
    assert_eq!(claimed.unit.id, id);
    let (_, candidate) = Tracker::new(store)
        .hand_off(
            id,
            claimed.attempt,
            &HandOff {
                commit: format!("c{second}"),
                base: String::from("t0"),
                checked: json!({ "commit": format!("c{second}"), "checks": [] }),
                checks: json!([]),
                scope: scope.map(String::from),
            },
            at(second),
        )
        .unwrap();
    (id, candidate)
}

fn ask_turn(
    store: &mut Store,
    lander: Option<&str>,
    (unit, candidate): (UnitId, tracker::CandidateId),
    second: i64,
) {
    BranchTurns::new(store)
        .ask(
            &TurnAsked {
                branch: "main",
                lander,
                alone: !matches!(lander, Some(scope) if scope != lane::SHARED_SCOPE),
                unit,
                candidate,
            },
            || at(second),
        )
        .unwrap();
}

fn loses_the_network(store: &mut Store, title: &str, second: i64) {
    let id = add(store, title, &[], second);
    let claimed = claim(store, second);
    assert_eq!(claimed.unit.id, id);
    Tracker::new(store)
        .escalate_with_cause(
            id,
            claimed.attempt,
            "no route to host",
            tracker::Cause::Network,
            at(second),
        )
        .unwrap();
}

fn requeue(store: &mut Store, unit: UnitId, second: i64) {
    Tracker::new(store)
        .requeue(unit, "the grammar is fixed", at(second))
        .unwrap();
}

fn holds_a_claim(store: &mut Store, second: i64) {
    add(store, "keep a lane busy", &[], second);
    claim(store, second);
}

const HOLDS_THE_STORES_SCHEMA: &str = "schema";
const SAME_AFTER_EVERY_MIGRATION: i64 = 1;

fn without_the_schema_number(value: &serde_json::Value, schema: i64) -> serde_json::Value {
    use serde_json::Value;

    match value {
        Value::Object(fields) => fields
            .iter()
            .map(|(name, held)| {
                let held = if name == HOLDS_THE_STORES_SCHEMA && held.is_number() {
                    assert_eq!(
                        *held, schema,
                        "{name} is not the schema version of the store"
                    );
                    Value::from(SAME_AFTER_EVERY_MIGRATION)
                } else {
                    without_the_schema_number(held, schema)
                };
                (name.clone(), held)
            })
            .collect(),
        Value::Array(items) => items
            .iter()
            .map(|item| without_the_schema_number(item, schema))
            .collect(),
        held => held.clone(),
    }
}

fn snapshot(name: &str, value: &serde_json::Value) {
    let value = &without_the_schema_number(value, store::SCHEMA_VERSION);
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(format!("{name}.json"));
    let shown = format!("{}\n", serde_json::to_string_pretty(value).unwrap());
    if std::env::var_os("WF_UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&path, &shown).unwrap();
    }
    let held = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        held == shown,
        "the --json shape of {name} changed from {}; an overseeing agent parses it, so change it on purpose: rerun with WF_UPDATE_SNAPSHOTS=1 to write the new shape and review the diff\n{shown}",
        path.display()
    );
}

#[test]
fn status_json_shows_the_people_recorded_for_the_attempt_under_a_lane_or_session() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let issue = tracker::Outside::new("github:o/r#42", "fix the parser", "issue");
    let take = |store: &mut Store, holder: &str, approver: &str, second| {
        Tracker::new(store)
            .with_issue_people(Some(tracker::IssuePeople {
                asked_by: String::from("reporter"),
                approved_by: approver.to_owned(),
            }))
            .claim_outside(holder, TTL, at(second), std::slice::from_ref(&issue))
            .unwrap()
            .unwrap()
    };
    let os = test_services::Scripted::new();
    let shown = |store: &mut Store, second| {
        let status = status(store, &os, at(second), None, &NO_SCOPES, None).unwrap();
        serde_json::to_value(status).unwrap()
    };
    let first = take(&mut store, "lane-1", "first", 1);
    let lane = &shown(&mut store, 2)["lanes"][0];
    assert_eq!(lane["asked_by"], "reporter");
    assert_eq!(lane["approved_by"], "first");

    Tracker::new(&mut store)
        .let_go(first.unit.id, first.attempt, "retry", at(3))
        .unwrap();
    let queued = &shown(&mut store, 4)["queue"]["takeable"][0];
    assert_eq!(queued["asked_by"], "reporter");
    assert_eq!(queued["approved_by"], "first");

    let next = take(&mut store, "codex-thread-2", "second", 5);
    let session = &shown(&mut store, 6)["owner_sessions"][0];
    assert_eq!(session["attempt"], next.attempt);
    assert_eq!(session["asked_by"], "reporter");
    assert_eq!(session["approved_by"], "second");
    Tracker::new(&mut store)
        .escalate(next.unit.id, next.attempt, "needs advice", at(7))
        .unwrap();
    let stuck = &shown(&mut store, 8)["needs_the_owner"]["stuck"][0];
    assert_eq!(stuck["asked_by"], "reporter");
    assert_eq!(stuck["approved_by"], "second");
}

#[test]
fn status_json_keeps_its_documented_shape() {
    let db = Db::new();
    let mut store = db.store();
    let run = up(&mut store, 0);
    Runs::new(&mut store)
        .move_to_build(&run, &os::Build::of(b"first"), || at(0))
        .unwrap();
    let key = ask(&mut store, "deploy-key", "Which deploy key?", 1);
    add(&mut store, "deploy staging", std::slice::from_ref(&key), 2);
    let stuck = stick(&mut store, "fix the parser", 3);
    let needs = add(&mut store, "use the parser", &[On::Unit(stuck)], 4);
    wait_in_session(&mut store, "ship the release", vec![On::Unit(needs)], 5);
    land(&mut store, "land me", 6);
    break_the_branch(&mut store, 7);
    wait_in_session(
        &mut store,
        "deploy production",
        vec![key, On::Time(at(3600))],
        8,
    );
    let building = add(&mut store, "build the release", &[], 9);
    let claimed = claim(&mut store, 9);
    assert_eq!(claimed.unit.id, building);
    Tracker::new(&mut store)
        .note(stuck, "read the grammar", at(9))
        .unwrap();
    let mut waits = LaneWaits::new(&mut store);
    waits
        .waits_for_room(
            "lane-1",
            &RoomWait {
                unit: building,
                attempt: claimed.attempt,
                memory: Some(10 << 30),
                slots: vec![String::from("heavy")],
                why: String::from("no room: it needs 10 GiB free"),
            },
            || at(9),
        )
        .unwrap();
    for lane in ["lane-2", "lander"] {
        waits
            .paused_for_usage(
                lane,
                at(600),
                "claude: 5% of the 5-hour window is left, under the 8% the lanes keep",
                || at(9),
            )
            .unwrap();
    }
    let landing = ready_to_land(&mut store, "land the release", None, 9);
    loses_the_network(&mut store, "fetch the parser", 9);
    loses_the_network(&mut store, "fetch the lexer", 9);
    ask_turn(&mut store, None, landing, 9);
    let os = test_services::Scripted::new();
    os.set_lingering(os::Lingering::On);
    os.set_disk(Ok(os::Disk {
        free: 14 << 30,
        total: 900 << 30,
    }));
    let mut shown = status(
        &mut store,
        &os,
        at(9),
        None,
        &NO_SCOPES,
        Some(&os::Build::of(b"next")),
    )
    .unwrap();
    shown.mcp_json = Some(crate::install::McpJsonDrift {
        found: crate::install::Found::NoEntry,
        run: String::from("toy mcp --install"),
    });
    assert_eq!(
        shown
            .waits
            .usage
            .iter()
            .map(|line| (line.provider, line.until))
            .collect::<Vec<_>>(),
        [(Some(lane::Plan::Claude), Some(at(600)))]
    );
    let text = crate::output::Render::human(&shown);
    assert!(
        text.starts_with("the repo's .mcp.json has no wf server, so sessions you start here may not get wf's tools: run `toy mcp --install`\n"),
        "{text}"
    );
    assert!(
        text.contains("lane-1 waits since")
            && text.contains("for 10.0 GiB of memory and the slot heavy to start unit"),
        "{text}"
    );
    assert!(
        text.contains("lane-2, lander claim nothing until"),
        "{text}"
    );
    assert!(
        text.contains("  lander holds main for unit 9 \"land the release\", alone, since"),
        "{text}"
    );
    let noted = format!(
        ": the grammar is ambiguous; 2 units wait on it\n    tried: note by the operator at {}: read the grammar\n",
        at(9)
    );
    assert!(text.contains(&noted), "{text}");
    let listed: Vec<&str> = text
        .lines()
        .skip_while(|line| !line.starts_with("  incident "))
        .take(3)
        .collect();
    assert!(
        listed.len() == 3
            && listed[0].contains(", network: 2 units stuck since")
            && listed[1].starts_with("    unit 10 \"fetch the parser\" is stuck since")
            && listed[2].starts_with("    unit 11 \"fetch the lexer\" is stuck since"),
        "stuck units are listed under their incident: {text}"
    );
    assert_eq!(shown.needs_the_owner.stuck[0].waiting, 2);
    assert_eq!(shown.needs_the_owner.questions[0].waiting, 2);
    assert_eq!(shown.broken_branch[0].failing, ["tests"]);
    snapshot("status", &serde_json::to_value(&shown).unwrap());

    let this_schema = store::SCHEMA_VERSION;
    let kept = without_the_schema_number(&serde_json::to_value(&shown).unwrap(), this_schema);
    let build = shown.run.as_mut().unwrap().build.as_mut().unwrap();
    build.schema = Some(this_schema + 1);
    let after_a_migration = serde_json::to_value(&shown).unwrap();
    assert_eq!(
        without_the_schema_number(&after_a_migration, this_schema + 1),
        kept,
        "a new migration must not change the snapshot, or two changes that each add one cannot land together"
    );
}

#[test]
fn status_shows_the_state_directory_warning_once_and_keeps_it_in_json() {
    let db = Db::new();
    let mut shown = status_with_listed(&mut db.store(), &[]);
    let line = "warning about where the state is kept";
    shown.state_dir_warning = Some(line);
    let text = crate::output::Render::human(&shown);
    assert_eq!(
        text.lines().filter(|&part| part == line).count(),
        1,
        "{text}"
    );
    assert_eq!(
        serde_json::to_value(&shown).unwrap()["state_dir_warning"],
        line
    );
}

#[test]
fn status_repeats_while_a_run_is_open_that_it_ends_at_the_last_logout_unless_lingering_is_on() {
    let db = Db::new();
    let mut store = db.store();
    let os = test_services::Scripted::new();
    os.set_lingering(os::Lingering::Off);
    let show = |store: &mut Store| {
        let shown = status(store, &os, at(1), None, &NO_SCOPES, None).unwrap();
        crate::output::Render::human(&shown)
    };
    let closed = show(&mut store);
    assert!(!closed.contains("linger"), "no run is open: {closed}");
    up(&mut store, 0);
    let off = show(&mut store);
    assert!(
        off.contains("the run ends at your last logout") && off.contains("loginctl enable-linger"),
        "{off}"
    );
    os.set_lingering(os::Lingering::Unknown {
        why: String::from("permission denied"),
    });
    let unknown = show(&mut store);
    assert!(
        unknown.contains("unknown") && unknown.contains("permission denied"),
        "{unknown}"
    );
    os.set_lingering(os::Lingering::On);
    let on = show(&mut store);
    assert!(!on.contains("logout") && !on.contains("linger"), "{on}");
}

fn scope_named_by_title(unit: &tracker::Unit) -> String {
    unit.title.clone()
}

fn zelda_and_link() -> lane::Scopes {
    lane::Scopes::new(
        vec![
            lane::Scope::shared(["src/**"]).unwrap(),
            lane::Scope::new("zelda", ["zelda/**"]).unwrap(),
            lane::Scope::new("link", ["link/**"]).unwrap(),
        ],
        scope_named_by_title,
    )
    .unwrap()
}

#[test]
fn with_scopes_status_shows_the_shared_lander_each_scope_lander_with_work_or_left_down_and_the_branch_queue()
 {
    let db = Db::new();
    let mut store = db.store();
    let run = up(&mut store, 0);
    let zelda = ready_to_land(&mut store, "zelda", Some("zelda"), 1);
    let shared = ready_to_land(&mut store, "shared", Some("shared"), 2);
    let link_seat = tracker::ScopeSeats::new(&mut store)
        .seat_of("link")
        .unwrap();
    Runs::new(&mut store)
        .leave_down(run.id, link_seat, "it died twice", || at(3))
        .unwrap();
    ask_turn(&mut store, Some("zelda"), zelda, 4);
    ask_turn(&mut store, Some(lane::SHARED_SCOPE), shared, 5);
    let scopes = zelda_and_link();
    let shown = status(
        &mut store,
        &test_services::Scripted::new(),
        at(6),
        None,
        &Landers {
            branch: "main",
            scopes: Some(&scopes),
            landing_limit: lane::LANDING_LIMIT,
            fetched_base: None,
        },
        None,
    )
    .unwrap();
    let names: Vec<(&str, bool, Option<&str>)> = shown
        .scope_landers
        .iter()
        .map(|line| (line.lane.as_str(), line.running, line.left_down.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            ("lander.link", false, Some("it died twice")),
            ("lander.zelda", false, None)
        ],
        "a scope lander is shown while its scope has work or while it is left down"
    );
    assert_eq!(shown.unit_scopes, ["zelda", "link"]);
    let text = crate::output::Render::human(&shown);
    for line in [
        "and the lander of each scope with something to land (zelda, link) until down",
        "  lander: down\n",
        &format!(
            "  lander.link: down, left down: it died twice, next try at {}\n",
            super::clock_time(at(3) + tracker::FIRST_PAUSE)
        ),
        "  lander.zelda: down\n",
        "  lander.zelda holds main for unit 1 \"zelda\", beside other unit scopes, since",
        "  lander waits for main for unit 2 \"shared\", alone, since",
    ] {
        assert!(text.contains(line), "{line:?} in\n{text}");
    }
    let json = serde_json::to_value(&shown).unwrap();
    assert_eq!(json["turns"][0]["lander"], "lander.zelda");
    assert_eq!(json["turns"][0]["holds"], true);
    assert_eq!(json["turns"][1]["holds"], false);
}

#[test]
fn status_shows_the_stack_lander_a_run_keeps_or_still_has_and_never_as_a_lane() {
    let db = Db::new();
    let mut store = db.store();
    let os = test_services::Scripted::new();
    let run = up(&mut store, 0);
    let show = |store: &mut Store| status(store, &os, at(6), None, &NO_SCOPES, None).unwrap();
    assert_eq!(show(&mut store).stack_lander.map(|line| line.lane), None);
    let keeps = |store: &mut Store, stack_lander| {
        let up = Up {
            stack_lander: Some(stack_lander),
            ..Up::default()
        };
        Runs::new(store).up(&up, at(1)).unwrap();
    };
    keeps(&mut store, true);
    Runs::new(&mut store)
        .leave_down(run.id, tracker::STACK_LANDER_SEAT, "it died twice", || {
            at(3)
        })
        .unwrap();
    let mut shown = show(&mut store);
    shown.no_stack_lander = true;
    let text = crate::output::Render::human(&shown);
    for line in [
        ", keeping the stack lander\n",
        "  this run keeps no stack lander: ",
        &format!(
            "  stack-lander: down, left down: it died twice, next try at {}\n",
            super::clock_time(at(3) + tracker::FIRST_PAUSE)
        ),
    ] {
        assert!(text.contains(line), "{line:?} in\n{text}");
    }
    start_member(&mut store, &os, run.id, (tracker::STACK_LANDER_SEAT, 1), 4);
    keeps(&mut store, false);
    let shown = show(&mut store);
    assert!(
        shown.stack_lander.is_some_and(|line| line.running),
        "it is shown until the gate it runs is through"
    );
    assert_eq!(shown.lanes.len(), 1);
}

#[test]
fn status_gives_a_seats_next_try_and_none_when_the_run_stops_first_or_only_up_brings_it_back() {
    let db = Db::new();
    let mut store = db.store();
    let run = up(&mut store, 0);
    let mut runs = Runs::new(&mut store);
    runs.leave_down(run.id, 1, "it died twice", || at(3))
        .unwrap();
    runs.leave_down_until_up(run.id, tracker::LANDER_SEAT, "its file is unread", || at(3))
        .unwrap();
    let next = at(3) + tracker::FIRST_PAUSE;
    let show = |store: &mut Store, second| {
        status(
            store,
            &test_services::Scripted::new(),
            at(second),
            None,
            &NO_SCOPES,
            None,
        )
        .unwrap()
    };
    let shown = show(&mut store, 6);
    assert_eq!(
        (
            shown.lanes[0].next_try,
            shown.lander.as_ref().unwrap().next_try
        ),
        (Some(next), None)
    );
    let text = crate::output::Render::human(&shown);
    assert!(
        text.contains(&format!(
            "  lane-1: down, left down: it died twice, next try at {}\n",
            super::clock_time(next)
        )),
        "{text}"
    );
    assert!(
        text.contains("  lander: down, left down: its file is unread\n"),
        "{text}"
    );
    let json = serde_json::to_value(&shown).unwrap();
    assert_eq!(json["lanes"][0]["next_try"], next.to_string());
    Runs::new(&mut store).down(None, at(7)).unwrap();
    assert_eq!(show(&mut store, 8).lanes[0].next_try, None);
}

#[test]
fn status_shows_a_running_scope_lander_even_after_its_queue_empties() {
    let db = Db::new();
    let mut store = db.store();
    let os = test_services::Scripted::new();
    let tag = lane::MemberTag {
        run: up(&mut store, 0).id,
        seat: tracker::ScopeSeats::new(&mut store)
            .seat_of("link")
            .unwrap(),
        start: 1,
    };
    let output = tempfile::tempdir().unwrap();
    let mut request = job_request("toy lander --scope link", "/work", output.path());
    request.tag = Some(tag.to_string());
    let job = jobs::Jobs::new(&mut store, &os)
        .launch(&request, "keeper", at(1))
        .unwrap();
    os.set(
        &job.name,
        os::Observed::Running {
            pid: 1,
            memory_in_use: None,
        },
    );
    let shown = status(
        &mut store,
        &os,
        at(2),
        None,
        &Landers {
            branch: "main",
            scopes: Some(&zelda_and_link()),
            landing_limit: lane::LANDING_LIMIT,
            fetched_base: None,
        },
        None,
    )
    .unwrap();
    let json = serde_json::to_value(&shown).unwrap();
    let lander = &json["scope_landers"][0];
    assert_eq!(lander["lane"], "lander.link", "{json}");
    assert_eq!(lander["running"], true, "{json}");
    assert_eq!(lander["job"], job.name.to_string(), "{json}");
}

#[test]
fn status_leads_with_the_installed_build_while_the_run_is_on_another() {
    let db = Db::new();
    let mut store = db.store();
    let (first, next) = (os::Build::of(b"first"), os::Build::of(b"next"));
    let shown = |store: &mut Store, installed: Option<&os::Build>| {
        let shown = status(
            store,
            &test_services::Scripted::new(),
            at(9),
            None,
            &NO_SCOPES,
            installed,
        )
        .unwrap();
        (
            shown.on_another_build.is_some(),
            crate::output::Render::human(&shown),
        )
    };
    assert!(
        !shown(&mut store, Some(&first)).0,
        "with no run, no fleet runs a wf build"
    );
    let run = up(&mut store, 0);
    let (apart, text) = shown(&mut store, Some(&first));
    assert!(
        !apart && text.starts_with("nothing waits on the operator"),
        "a run that names no wf build is about to get one from its keeper, and may have no lane running: {text}"
    );
    let run = Runs::new(&mut store)
        .move_to_build(&run, &first, || at(1))
        .unwrap();
    let (apart, text) = shown(&mut store, Some(&next));
    assert!(apart);
    assert!(
        text.starts_with(&format!(
            "the installed wf build {next} is not the run's: lanes and lander still run wf build {first}; up moves them onto it, and sessions keep running\n"
        )),
        "{text}"
    );
    assert_eq!(next.to_string().len(), os::BUILD_SHOWN_DIGITS);
    let (apart, text) = shown(&mut store, None);
    assert!(
        !apart && text.starts_with("nothing waits on the operator"),
        "a status that cannot read its own wf build leaves the line out: {text}"
    );
    let (apart, text) = shown(&mut store, Some(&first));
    assert!(
        !apart && text.starts_with("nothing waits on the operator"),
        "the run's own wf build: {text}"
    );
    Runs::new(&mut store)
        .move_to_build(&run, &next, || at(2))
        .unwrap();
    assert!(
        !shown(&mut store, Some(&next)).0,
        "once its keeper moved the run"
    );
}

#[test]
fn a_lane_waiting_for_another_steps_build_is_shown_with_its_unit_and_why() {
    let db = Db::new();
    let mut store = db.store();
    let building = add(&mut store, "use the build", &[], 1);
    let claimed = claim(&mut store, 1);
    LaneWaits::new(&mut store)
        .waits_for_build(
            "lane-1",
            &BuildWait {
                unit: building,
                attempt: claimed.attempt,
                why: String::from("the build out under key 0123456789ab is being built by job 4"),
            },
            || at(2),
        )
        .unwrap();
    let shown = status(
        &mut store,
        &test_services::Scripted::new(),
        at(3),
        None,
        &NO_SCOPES,
        None,
    )
    .unwrap();
    assert_eq!(shown.waits.builds.len(), 1);
    let text = crate::output::Render::human(&shown);
    assert!(
        text.contains("lane-1 waits since")
            && text.contains("\"use the build\" at attempt 1: the build out under key 0123456789ab is being built by job 4"),
        "{text}"
    );
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "reads who holds a lock from /proc")]
fn status_shows_a_key_a_process_writes_the_processes_waiting_on_it_and_a_key_whose_writer_is_gone()
{
    let db = Db::new();
    drop(db.store());
    let state_dir = db.path.parent().unwrap().to_path_buf();
    let mut cache = cache::Cache::open(&state_dir).unwrap();
    let key = cache
        .key("summary")
        .unwrap()
        .value("toolchain", "nightly")
        .build()
        .unwrap();
    let gone = cache
        .key("left")
        .unwrap()
        .value("toolchain", "nightly")
        .build()
        .unwrap();
    let cache::Entry::Miss(writer) = cache.entry(&key).unwrap() else {
        panic!("a cold key is a miss");
    };
    let mut store = db.store();
    let mut change = store.change().unwrap();
    cache::change_entry(
        &mut change,
        gone.hex(),
        cache::EntryChange::Claim {
            by: cache::Builder::Process(cache::ProcessWriter {
                pid: 1,
                token: String::from("gone"),
            }),
        },
        "test",
        "",
        at(1),
    )
    .unwrap();
    change.commit().unwrap();
    let polling = cache::Entries::of(&state_dir)
        .hold_waiting(gone.hex())
        .unwrap();
    let waiting_dir = state_dir.clone();
    let waiting_key = key.clone();
    let waiter = std::thread::spawn(move || {
        let mut other = cache::Cache::open(&waiting_dir).unwrap();
        matches!(other.entry(&waiting_key).unwrap(), cache::Entry::Hit(_))
    });
    let me = std::process::id();
    let mut keys = Vec::new();
    for _ in 0..200 {
        keys = super::keys_written(
            &mut store,
            &test_services::Scripted::new(),
            &state_dir,
            at(2),
        )
        .unwrap();
        if keys
            .iter()
            .any(|line| line.key == key.hex() && !line.waiting.is_empty())
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let written = keys.iter().find(|line| line.key == key.hex()).unwrap();
    assert_eq!(written.name.as_deref(), Some("summary"));
    assert_eq!(
        written.by,
        format!("process {me}, outside any job wf started")
    );
    assert_eq!(written.waiting.len(), 1);
    assert_eq!(written.waiting[0].pid, me);
    let left = keys.iter().find(|line| line.key == gone.hex()).unwrap();
    assert!(left.by.contains("ended without committing"), "{}", left.by);
    assert_eq!(
        left.waiting
            .iter()
            .map(|waiting| waiting.pid)
            .collect::<Vec<_>>(),
        [me],
        "a process polling on a key holds its waiting lock, so status names it"
    );
    drop(polling);
    let text = written.line();
    assert!(
        text.contains(&format!(
            "the cache key {} summary is being written",
            &key.hex()[..12]
        )) && text.contains(&format!("waiting on it: process {me}")),
        "{text}"
    );
    let out = state_dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    writer.commit(&out).unwrap();
    assert!(waiter.join().unwrap());
    let keys = super::keys_written(
        &mut store,
        &test_services::Scripted::new(),
        &state_dir,
        at(3),
    )
    .unwrap();
    assert!(keys.iter().all(|line| line.key != key.hex()));
}

#[test]
fn a_writer_is_called_ended_only_when_the_locks_were_read_and_do_not_name_it() {
    let db = Db::new();
    drop(db.store());
    let state_dir = db.path.parent().unwrap().to_path_buf();
    let mut cache = cache::Cache::open(&state_dir).unwrap();
    let key = cache.key("summary").unwrap().build().unwrap();
    let cache::Entry::Miss(_writes) = cache.entry(&key).unwrap() else {
        panic!("a cold key is a miss");
    };
    let mut store = db.store();
    let mut shown = |read: &dyn Fn(&Path) -> std::io::Result<os::FlockHolders>| {
        let os = test_services::Scripted::new();
        let mut keys =
            super::keys_written_as_read_by(read, &mut store, &os, &state_dir, at(2)).unwrap();
        assert_eq!(keys.len(), 1);
        keys.remove(0)
    };
    let me = std::process::id();
    let is_writing = |lock: &Path| lock.to_string_lossy().ends_with(".writing");

    let unread = shown(&|_| Err(std::io::ErrorKind::NotFound.into())).line();
    assert!(
        unread.contains(&format!("by process {me}; cannot tell whether"))
            && !unread.contains("ended without committing"),
        "{unread}"
    );

    let only_waiters_unread = shown(&|lock| {
        if is_writing(lock) {
            os::read_flock_holders(lock)
        } else {
            Err(std::io::Error::other("no lsof"))
        }
    })
    .line();
    assert!(
        only_waiters_unread.ends_with("; cannot tell who waits on it: no lsof"),
        "{only_waiters_unread}"
    );

    let other = u32::MAX;
    let listing = format!("p{me}\nf7\nn/s/key.writing\np{other}\nf9\nn/s/key.writing\n");
    let listed = shown(&|lock| {
        Ok(os::parse_flock_openers(if is_writing(lock) {
            &listing
        } else {
            ""
        }))
    });
    assert_eq!(
        listed.by,
        format!("process {me}, outside any job wf started")
    );
    assert_eq!(
        listed.waiting.iter().map(|on| on.pid).collect::<Vec<_>>(),
        [other]
    );
    let told = serde_json::to_value(&listed).unwrap();
    assert!(
        told.get("cannot_tell").is_none(),
        "a reading that worked leaves nothing untold: {told}"
    );

    let nobody = shown(&|_| Ok(os::parse_flock_openers("")));
    assert!(
        nobody.by.contains("ended without committing"),
        "{}",
        nobody.by
    );
}

#[test]
fn status_calls_the_binary_a_wf_build_and_names_a_kept_build() {
    let db = Db::new();
    let mut store = db.store();
    let (first, next) = (os::Build::of(b"first"), os::Build::of(b"next"));
    let run = up(&mut store, 0);
    Runs::new(&mut store)
        .move_to_build(&run, &first, || at(1))
        .unwrap();
    let building = add(&mut store, "use the kept output", &[], 1);
    let claimed = claim(&mut store, 1);
    let key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    LaneWaits::new(&mut store)
        .waits_for_build(
            "lane-1",
            &BuildWait {
                unit: building,
                attempt: claimed.attempt,
                why: lane::waits_for_builder("out", key, lane::WrittenBy::Job(jobs::JobId(4))),
            },
            || at(2),
        )
        .unwrap();
    let shown = status(
        &mut store,
        &test_services::Scripted::new(),
        at(3),
        None,
        &NO_SCOPES,
        Some(&next),
    )
    .unwrap();
    let text = crate::output::Render::human(&shown);
    let binary = format!(
        "the installed wf build {next} is not the run's: lanes and lander still run wf build {first};"
    );
    let kept = "\"use the kept output\" at attempt 1: the build out under key 0123456789ab is being built by job 4";
    assert!(
        text.starts_with(&binary),
        "the installed binary is a wf build in status, so it is never read as a kept build: say \"wf build\" where a message means the binary, in\n{text}"
    );
    assert!(
        text.contains(kept),
        "a kept build is named in status, so it is never read as the binary: say \"the build <name>\" where a message means a kept build, in\n{text}"
    );
    for line in text.lines() {
        assert!(
            !line.contains(" build ")
                || line.contains("wf build")
                || line.contains("the build out"),
            "every build status speaks of is a wf build or a named kept build: {line:?}"
        );
    }
}

#[test]
fn news_json_keeps_its_documented_shape() {
    let db = Db::new();
    let mut store = db.store();
    let run = up(&mut store, 0);
    let key = ask(&mut store, "deploy-key", "Which deploy key?", 1);
    add(&mut store, "deploy staging", &[key], 2);
    stick(&mut store, "fix the parser", 3);
    break_the_branch(&mut store, 4);
    land(&mut store, "land me", 5);
    Runs::new(&mut store)
        .leave_down(run.id, 1, "it died twice in ten minutes", || at(6))
        .unwrap();
    let mut waits = LaneWaits::new(&mut store);
    for lane in ["lane-1", "lander"] {
        waits
            .paused_for_usage(
                lane,
                at(600),
                "5% of the 5-hour window is left, under the 8% the lanes keep",
                || at(7),
            )
            .unwrap();
    }
    loses_the_network(&mut store, "fetch the parser", 8);
    loses_the_network(&mut store, "fetch the lexer", 9);
    let again = stick(&mut store, "rename the module", 10);
    requeue(&mut store, again, 11);
    let claimed = claim(&mut store, 12);
    Tracker::new(&mut store)
        .escalate(again, claimed.attempt, "still ambiguous", at(12))
        .unwrap();
    requeue(&mut store, again, 13);
    let claimed = claim(&mut store, 14);
    Tracker::new(&mut store)
        .finish(again, claimed.attempt, "renamed", at(14))
        .unwrap();
    let shown = read_news(&store, Cursor::START, at(200), &BTreeMap::new()).unwrap();
    assert!(shown.woke);
    let text = crate::output::Render::human(&shown);
    assert!(
        text.contains(": 2 units are stuck for one machine-wide cause, network\n    unit 5 \"fetch the parser\": no route to host\n    unit 6 \"fetch the lexer\": no route to host\n"),
        "{text}"
    );
    snapshot("news", &serde_json::to_value(&shown).unwrap());
}

#[test]
fn news_up_to_a_time_starts_at_the_run_open_then_and_lists_what_is_not_as_of_then() {
    let db = Db::new();
    let mut store = db.store();
    ask(&mut store, "before-the-run", "Which run?", 1);
    let run = up(&mut store, 10);
    ask(&mut store, "deploy-key", "Which deploy key?", 11);
    Runs::new(&mut store)
        .leave_down(run.id, 1, "it died twice in ten minutes", || at(12))
        .unwrap();
    Tracker::new(&mut store)
        .withdraw(
            &QuestionRef::Name(String::from("deploy-key")),
            "no longer needed",
            at(30),
        )
        .unwrap();
    up(&mut store, 31);
    let down = Runs::new(&mut store)
        .down(Some(jiff::SignedDuration::ZERO), at(40))
        .unwrap();
    assert!(Runs::new(&mut store).close(&down, || at(40)).unwrap());
    let shown = read_news_up_to(&store, None, at(20), at(200), &BTreeMap::new()).unwrap();
    let text = crate::output::Render::human(&shown);
    assert!(
        text.contains("not as of then: lane-1 of run 1 was left down at 2027-01-15T08:00:12Z and brought back since, so it is not among the news: it died twice in ten minutes\n"),
        "{text}"
    );
    snapshot("news_up_to", &serde_json::to_value(&shown).unwrap());
}

type Change = fn(&mut Store);

fn waited(change: Change, tiers: &BTreeMap<NewsKind, Tier>) -> (super::NewsShown, SignedDuration) {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    holds_a_claim(&mut store, 1);
    let after = Cursor::now(store.sql().unwrap(), Cursor::START, at(20)).unwrap();
    let clock = Arc::new(VirtualClock::new(at(20)));
    let path = db.path.clone();
    let changed = std::sync::Mutex::new(false);
    clock.on_sleep(move |_| {
        let mut done = changed.lock().unwrap();
        if !*done {
            change(&mut open(&path));
            *done = true;
        }
    });
    let shown = wait_for_news(&store, after, WAIT, clock.as_ref(), tiers, &|| {}).unwrap();
    (shown, clock.now().duration_since(at(20)))
}

#[test]
fn units_stuck_for_one_checks_missing_program_are_one_incident() {
    let db = Db::new();
    let mut store = db.store();
    for (title, second) in [("fetch the parser", 1), ("read the grammar", 2)] {
        let unit = add(&mut store, title, &[], second);
        let claimed = claim(&mut store, second);
        let cause = tracker::Cause::MissingCheckProgram {
            check: String::from("tests"),
            program: String::from("carg0"),
        };
        Tracker::new(&mut store)
            .escalate_with_cause(unit, claimed.attempt, "no carg0", cause, at(second))
            .unwrap();
    }
    let os = test_services::Scripted::new();
    let shown = status(&mut store, &os, at(3), None, &NO_SCOPES, None).unwrap();
    let text = crate::output::Render::human(&shown);
    let headings: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("  incident "))
        .collect();
    assert_eq!(headings.len(), 1, "{text}");
    assert!(
        headings[0].contains("missing program carg0 of the check tests: 2 units stuck"),
        "{text}"
    );
}

#[test]
fn units_whose_repair_changed_nothing_are_counted_together_whatever_their_reasons_name() {
    let db = Db::new();
    let mut store = db.store();
    let cause = |name: &str| tracker::Cause::Named(String::from(name));
    for (pull, by, second) in [
        (937, cause("repair changed nothing"), 1),
        (938, cause("repair changed nothing"), 7200),
        (939, cause("merge refused"), 7201),
        (940, tracker::Cause::Unclassified, 7202),
        (941, tracker::Cause::Unclassified, 7203),
    ] {
        let unit = add(&mut store, &format!("change {pull}"), &[], second);
        let claimed = claim(&mut store, second);
        let why = format!("can't: pull request {pull}");
        Tracker::new(&mut store)
            .escalate_with_cause(unit, claimed.attempt, &why, by, at(second))
            .unwrap();
    }
    let os = test_services::Scripted::new();
    let shown = status(&mut store, &os, at(7204), None, &NO_SCOPES, None).unwrap();
    let text = crate::output::Render::human(&shown);
    let under: Vec<&str> = text
        .lines()
        .skip_while(|line| !line.starts_with("  cause "))
        .take(3)
        .collect();
    assert!(
        under[0].starts_with("  cause repair changed nothing: 2 units stuck since "),
        "{text}"
    );
    assert!(under[1].ends_with("pull request 937"), "{text}");
    assert!(under[2].ends_with("pull request 938"), "{text}");
    let headings = text.lines().filter(|line| line.starts_with("  cause "));
    assert_eq!(headings.count(), 1, "{text}");
    assert!(text.contains("    cause merge refused\n"), "{text}");
    let html = super::Page::of(
        "toy",
        &shown,
        &mut store,
        super::Shows::Everything,
        jiff::tz::TimeZone::UTC,
    )
    .unwrap()
    .html();
    assert!(
        html.contains("2 units stuck for cause repair changed nothing"),
        "{html}"
    );
}

#[test]
fn an_incident_marks_the_unit_that_is_stuck_again_with_its_requeue() {
    let db = Db::new();
    let mut store = db.store();
    loses_the_network(&mut store, "fetch the parser", 1);
    let held = Tracker::new(&mut store)
        .list(Some(machines::unit::State::Stuck))
        .unwrap();
    let unit = held[0].id;
    Tracker::new(&mut store)
        .requeue_by_factory(unit, "the network is back", at(2))
        .unwrap();
    let claimed = claim(&mut store, 3);
    Tracker::new(&mut store)
        .escalate_with_cause(
            unit,
            claimed.attempt,
            "timed out",
            tracker::Cause::Network,
            at(3),
        )
        .unwrap();
    let shown = read_news(&store, Cursor::START, at(4), &BTreeMap::new()).unwrap();
    let text = crate::output::Render::human(&shown);
    let line = format!(
        "    unit {unit} \"fetch the parser\" stuck again after factory requeued it at {} (\"the network is back\"): timed out\n",
        at(2)
    );
    assert!(text.contains(&line), "{text}");
}

#[test]
fn an_idle_wait_skips_the_history_but_not_a_change_after_a_long_silence() {
    let db = Db::new();
    let store = db.store();
    let sql = store.sql().unwrap();
    sql.set_prepared_statement_cache_capacity(256);
    let clock = VirtualClock::new(at(0));
    let path = db.path.clone();
    clock.on_sleep(move |now| {
        if now == at(120) {
            ask(&mut open(&path), "which", "Which way?", 120);
        }
    });
    let shown = wait_for_news(
        &store,
        Cursor::START,
        WAIT,
        &clock,
        &BTreeMap::new(),
        &|| {},
    )
    .unwrap();
    assert!(shown.woke);
    assert_eq!(clock.now(), at(120));
    let reads = sql
        .prepare_cached("SELECT max(id) FROM question")
        .unwrap()
        .get_status(rusqlite::StatementStatus::Run);
    assert_eq!(
        reads, 2,
        "read the news once at the start and again when the question arrives"
    );
}

#[test]
fn a_busy_lane_does_not_make_news_reread_the_history_between_looks() {
    let db = Db::new();
    let mut store = db.store();
    let unit = add(&mut store, "a long build", &[], 0);
    let attempt = claim(&mut store, 0).attempt;
    let sql = store.sql().unwrap();
    sql.execute(
        "INSERT INTO job (name, state, spec, launched_at) VALUES ('build', 'running', '{}', 0)",
        [],
    )
    .unwrap();
    let job = sql.last_insert_rowid();
    let after = Cursor::now(sql, Cursor::START, at(10)).unwrap();
    sql.flush_prepared_statement_cache();
    sql.set_prepared_statement_cache_capacity(256);
    let clock = VirtualClock::new(at(10));
    let writer = std::cell::RefCell::new(db.store());
    let tiers = BTreeMap::from([(NewsKind::UsagePause, Tier::Wake)]);
    let shown = wait_for_news(&store, after, WAIT, &clock, &tiers, &|| {
        let mut writer = writer.borrow_mut();
        let now = clock.now();
        let seconds = now.duration_since(at(0)).as_secs();
        writer
            .sql()
            .unwrap()
            .execute(
                "INSERT INTO job_memory (job, minute, most) VALUES (?1, ?2, ?3)
                 ON CONFLICT (job, minute) DO UPDATE SET most = excluded.most",
                rusqlite::params![job, seconds / 60, seconds],
            )
            .unwrap();
        if now == at(40) {
            Tracker::new(&mut writer)
                .renew(unit, attempt, TTL, now)
                .unwrap();
        }
        if now == at(80) {
            LaneWaits::new(&mut writer)
                .waits_for_room(
                    "lane-1",
                    &RoomWait {
                        unit,
                        attempt,
                        memory: Some(1024),
                        slots: Vec::new(),
                        why: String::from("busy"),
                    },
                    || now,
                )
                .unwrap();
        }
        if now == at(120) {
            ask(&mut writer, "which", "Which way?", 120);
        }
    })
    .unwrap();
    assert!(shown.woke);
    assert_eq!(clock.now(), at(120));
    assert_eq!(shown.items[0].item.kind, NewsKind::QuestionAsked);
    let reads = sql
        .prepare_cached("SELECT max(id) FROM question")
        .unwrap()
        .get_status(rusqlite::StatementStatus::Run);
    assert_eq!(
        reads, 2,
        "skip the history for job observations, lease renewals and room waits"
    );
}

#[test]
fn a_usage_pause_moved_to_wake_ends_the_wait_without_repeating_a_resolved_question() {
    let db = Db::new();
    let mut store = db.store();
    ask(&mut store, "which", "Which way?", 0);
    let clock = VirtualClock::new(at(10));
    let path = db.path.clone();
    clock.on_sleep(move |now| {
        if now == at(12) {
            Tracker::new(&mut open(&path))
                .withdraw(
                    &QuestionRef::Name(String::from("which")),
                    "no longer needed",
                    now,
                )
                .unwrap();
        }
        if now == at(20) {
            LaneWaits::new(&mut open(&path))
                .paused_for_usage("lane-1", at(300), "usage limit", || now)
                .unwrap();
        }
    });
    let tiers = BTreeMap::from([
        (NewsKind::QuestionAsked, Tier::Summary),
        (NewsKind::UsagePause, Tier::Wake),
    ]);
    let shown = wait_for_news(&store, Cursor::START, WAIT, &clock, &tiers, &|| {}).unwrap();
    assert!(shown.woke);
    assert_eq!(shown.items.len(), 1);
    assert_eq!(shown.items[0].item.kind, NewsKind::UsagePause);
    let due = at(20) + tracker::SETTLED_AFTER;
    assert!((due..=due + NEWS_POLL).contains(&clock.now()));
}

#[test]
fn a_reminder_that_a_wait_passes_over_is_not_counted_as_told() {
    const THREE_DAYS: i64 = 3 * 24 * 60 * 60;
    let db = Db::new();
    let mut store = db.store();
    let probe = lane::OWNER_PR_PROBE;
    let review_by = |name: &str| tracker::Probing::WaitsFor {
        action: tracker::RequestedAction::Review,
        why: String::from("pull request #7 needs a review"),
        people: vec![name.to_owned()],
        you: false,
    };
    passes_and_waits(&mut store, "Merge the parser", probe, 1);
    github_answers(&mut store, probe, review_by("ada"), 2);
    let starts = 60 + THREE_DAYS;
    let clock = VirtualClock::new(at(starts));
    let replaces_ada = std::cell::RefCell::new(Some(db.store()));
    let tiers = BTreeMap::from([(NewsKind::WaitingOnPeople, Tier::Summary)]);
    let shown = wait_for_news(&store, Cursor::START, WAIT, &clock, &tiers, &|| {
        if let Some(mut store) = replaces_ada.take() {
            github_answers(&mut store, probe, review_by("bo"), starts + 1);
        }
    })
    .unwrap();
    let reminders = |shown: &super::NewsShown| {
        let kind = NewsKind::WaitingOnPeople;
        let told = shown.items.iter().filter(|told| told.item.kind == kind);
        told.map(|told| told.item.says.clone()).collect::<Vec<_>>()
    };
    assert_eq!(reminders(&shown), Vec::<String>::new(), "ada is not asked");
    let bo_is_due = at(starts + 10 + THREE_DAYS);
    let later = reminders(&read_news(&store, shown.cursor, bo_is_due, &tiers).unwrap());
    assert_eq!(later.len(), 1, "{later:?}");
    assert!(later[0].contains("bo"), "{later:?}");
}

#[test]
fn an_effect_already_in_flight_can_wake_news_on_its_own() {
    let db = Db::new();
    let mut store = db.store();
    let unit = add(&mut store, "check the base", &[], 0);
    let attempt = claim(&mut store, 0).attempt;
    let sql = store.sql().unwrap();
    sql.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
         VALUES (?1, ?2, 1, ?3, '{\"check\":\"tests\"}', ?4)",
        rusqlite::params![
            unit.0,
            attempt,
            tracker::GATE_BASE_STEP,
            at(1).as_millisecond()
        ],
    )
    .unwrap();
    let effect = sql.last_insert_rowid();
    let after = Cursor::now(sql, Cursor::START, at(10)).unwrap();
    let clock = VirtualClock::new(at(10));
    let writer = db.store();
    let shown = wait_for_news(&store, after, WAIT, &clock, &BTreeMap::new(), &|| {
        if clock.now() == at(20) {
            writer.sql().unwrap().execute(
                "UPDATE effect SET result = '{\"base\":\"b\",\"known\":{\"verdict\":\"fail\"}}',
                 ended_at = ?1 WHERE id = ?2",
                rusqlite::params![at(20).as_millisecond(), effect],
            ).unwrap();
        }
    })
    .unwrap();
    assert!(shown.woke);
    assert_eq!(shown.items[0].item.kind, NewsKind::BranchBroken);
    let due = at(20) + tracker::SETTLED_AFTER;
    assert!((due..=due + NEWS_POLL).contains(&clock.now()));
}

#[test]
fn a_long_wait_moved_to_wake_is_told_without_another_write() {
    let db = Db::new();
    let mut store = db.store();
    wait_in_session(&mut store, "deploy staging", vec![On::Time(at(3600))], 0);
    let after = Cursor::now(store.sql().unwrap(), Cursor::START, at(1700)).unwrap();
    let clock = VirtualClock::new(at(1700));
    let tiers = BTreeMap::from([(NewsKind::LongWait, Tier::Wake)]);
    let shown = wait_for_news(&store, after, WAIT, &clock, &tiers, &|| {}).unwrap();
    assert!(shown.woke);
    let due = at(0) + tracker::LONG_WAIT + tracker::SETTLED_AFTER;
    assert!(
        (due..=due + NEWS_POLL).contains(&clock.now()),
        "wake when the long wait settles"
    );
}

#[test]
fn each_wake_kind_ends_a_wait_at_the_next_look() {
    let wakes: &[(NewsKind, Change)] = &[
        (NewsKind::QuestionAsked, |store| {
            ask(store, "which", "Which way?", 20);
        }),
        (NewsKind::UnitStuck, |store| {
            stick(store, "fix the parser", 20);
        }),
        (NewsKind::StuckAgain, |store| {
            let unit = stick(store, "fix the parser", 20);
            requeue(store, unit, 20);
            let claimed = claim(store, 20);
            Tracker::new(store)
                .escalate(unit, claimed.attempt, "still ambiguous", at(20))
                .unwrap();
        }),
        (NewsKind::BranchBroken, |store| {
            break_the_branch(store, 20);
        }),
        (NewsKind::LaneLeftDown, |store| {
            let run = Runs::new(store).open_run().unwrap().unwrap();
            Runs::new(store)
                .leave_down(run.id, 1, "it died twice", || at(20))
                .unwrap();
        }),
        (NewsKind::RunEnded, |store| {
            let down = Runs::new(store)
                .down(Some(jiff::SignedDuration::ZERO), at(20))
                .unwrap();
            assert!(Runs::new(store).close(&down, || at(20)).unwrap());
        }),
        (NewsKind::LandingStalled, |store| {
            let run = Runs::new(store).open_run().unwrap().unwrap();
            let stalled = tracker::StalledLanding {
                since: at(2),
                says: String::from("none has landed"),
            };
            assert!(
                tracker::LandingWatch::new(store)
                    .stall(run.id, &stalled, at(20))
                    .unwrap()
            );
        }),
        (NewsKind::StackCheckFailed, |store| {
            let failed = tracker::FailedCheck {
                check: String::from("suite"),
                quick: false,
                pull_requests: vec![3],
                failures: vec![String::from("reads")],
                job: jobs::JobId(1),
                output: PathBuf::from("/jobs/output"),
            };
            let heads = BTreeMap::from([(3, String::from("a3f1c5"))]);
            assert!(
                tracker::FailedStacks::new(store)
                    .failed(failed, heads, at(20))
                    .unwrap()
            );
        }),
        (NewsKind::HeldLong, |store| {
            let unit = issue_unit(store, 7, &[], 2);
            let held = BTreeMap::from([(unit, String::from("the parser, in flight"))]);
            for second in [-3601, 20] {
                Tracker::new(store)
                    .watch_held(&held, Some(unit), at(second))
                    .unwrap();
            }
        }),
        (NewsKind::PlannedCommandFailed, |store| {
            ends_a_planned_down(store, machines::planned_command::Event::CannotStart);
        }),
        (NewsKind::PlannedCommandMissed, |store| {
            ends_a_planned_down(store, machines::planned_command::Event::TooLate);
        }),
        (NewsKind::KeeperFailing, |store| {
            let failing = tracker::KeeperTold {
                number: 7,
                since: at(2),
                says: String::from("another factory's keeper keeps failing"),
            };
            tracker::KeeperWatch::new(store)
                .see(&[failing], at(20))
                .unwrap();
        }),
        (NewsKind::ServiceManagerSlow, |store| {
            let slow = tracker::SlowManagerTold {
                since: at(2),
                says: String::from("the service manager answers too slowly"),
            };
            tracker::ManagerWatch::new(store)
                .see(Some(&slow), at(20))
                .unwrap();
        }),
        (NewsKind::BranchOverBudget, |store| {
            store
                .sql()
                .unwrap()
                .execute(
                    "INSERT INTO job (id, name, state, spec, launched_at) VALUES (90, 'check', 'running', '{}', 0)",
                    [],
                )
                .unwrap();
            let over = BTreeMap::from([(String::from("a/tests/a.rs"), String::from("took 90.0s"))]);
            assert!(
                Tracker::new(store)
                    .keep_files_over_budget(jobs::JobId(90), &over, at(20))
                    .unwrap()
            );
        }),
        (NewsKind::WaitingOnPeople, |store| {
            let probe = lane::OWNER_PR_PROBE;
            passes_and_waits(store, "Merge the parser", probe, 20);
            github_answers(
                store,
                probe,
                tracker::Probing::WaitsFor {
                    action: tracker::RequestedAction::Review,
                    why: String::from("pull request #7 needs a review"),
                    people: vec![String::from("operator")],
                    you: true,
                },
                20,
            );
        }),
        (NewsKind::AllWaitOnTheOperator, |store| {
            let key = ask(store, "which", "Which way?", 20);
            add(store, "deploy staging", &[key], 20);
            let held = Tracker::new(store)
                .list(Some(machines::unit::State::Claimed))
                .unwrap();
            Tracker::new(store)
                .escalate(held[0].id, held[0].attempt, "needs the operator", at(20))
                .unwrap();
        }),
    ];
    assert_eq!(
        wakes.iter().map(|(kind, _)| *kind).collect::<BTreeSet<_>>(),
        NewsKind::ALL
            .into_iter()
            .filter(|kind| kind.tier() == Tier::Wake)
            .collect::<BTreeSet<_>>(),
        "add a change that causes each new wake kind to this test, so it is proved to end a wait"
    );
    for (kind, change) in wakes {
        let (shown, took) = waited(*change, &BTreeMap::new());
        assert!(shown.woke, "{kind} did not wake: {:?}", shown.items);
        assert!(
            shown
                .items
                .iter()
                .any(|item| item.item.kind == *kind && item.tier == Tier::Wake),
            "{kind} is not among {:?}",
            shown.items
        );
        assert!(
            took <= tracker::SETTLED_AFTER + NEWS_POLL && took <= SignedDuration::from_secs(10),
            "{kind} woke the wait only after {took:#}"
        );
    }
}

fn ends_a_planned_down(store: &mut Store, event: machines::planned_command::Event) {
    let mut commands = tracker::PlannedCommands::new(store);
    let down = [String::from("down")];
    let id = commands.plan(&down, at(21), at(20)).unwrap().id;
    commands.end(id, event, "a reason", at(22)).unwrap();
}

fn finish_the_claimed_unit(store: &mut Store) {
    add(store, "another unit", &[], 20);
    let held = Tracker::new(store)
        .list(Some(machines::unit::State::Claimed))
        .unwrap();
    Tracker::new(store)
        .finish(held[0].id, held[0].attempt, "nothing to change", at(20))
        .unwrap();
}

#[test]
fn a_summary_kind_does_not_end_a_wait_unless_the_factory_moves_it_to_wake() {
    let (shown, took) = waited(finish_the_claimed_unit, &BTreeMap::new());
    assert!(!shown.woke, "{:?}", shown.items);
    assert_eq!(took, WAIT, "the wait ran its whole length");
    assert_eq!(
        shown
            .items
            .iter()
            .map(|item| (item.item.kind, item.tier))
            .collect::<Vec<_>>(),
        [(NewsKind::Finished, Tier::Summary)],
        "the summary is still returned when the wait ends"
    );
    let tiers = BTreeMap::from([(NewsKind::Finished, Tier::Wake)]);
    let (shown, took) = waited(finish_the_claimed_unit, &tiers);
    assert!(shown.woke);
    assert_eq!(took, NEWS_POLL);
}

fn job_request(command: &str, dir: &str, output: &Path) -> jobs::Request {
    jobs::Request {
        merge_check: false,
        command: command.split(' ').map(String::from).collect(),
        dir: PathBuf::from(dir),
        env: BTreeMap::new(),
        output_dir: output.to_path_buf(),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: std::time::Duration::from_secs(10),
        time_limit: None,
        tag: None,
        sandbox: None,
    }
}

fn ran_for(
    store: &mut Store,
    os: &test_services::Scripted,
    command: &str,
    dir: &str,
    from: i64,
    to: i64,
) {
    ran_as(store, os, command, dir, (from, to), 0, BTreeMap::new());
}

fn ran_as(
    store: &mut Store,
    os: &test_services::Scripted,
    command: &str,
    dir: &str,
    (from, to): (i64, i64),
    code: i32,
    env: BTreeMap<String, String>,
) {
    let mut jobs = jobs::Jobs::new(store, os);
    let output = tempfile::tempdir().unwrap();
    let mut request = job_request(command, dir, output.path());
    request.env = env;
    let job = jobs.launch(&request, "owner", at(from)).unwrap();
    os.set(
        &job.name,
        os::Observed::Ended(os::End {
            how: os::How::Exited { code },
            ended_at: Some(at(to)),
            memory_peak: None,
            cpu_ns: None,
            timed_out: false,
            asleep: None,
        }),
    );
    jobs.observe(job.id, at(to + 1)).unwrap();
}

#[test]
fn status_names_a_long_command_run_again_and_again_with_one_command_line_as_worth_caching() {
    let db = Db::new();
    let mut store = db.store();
    let os = test_services::Scripted::new();
    for run in 0..3 {
        ran_for(
            &mut store,
            &os,
            "make analysis",
            "/work",
            run * 1000,
            run * 1000 + 300,
        );
        ran_for(
            &mut store,
            &os,
            "make quick",
            "/work",
            run * 1000,
            run * 1000 + 10,
        );
        ran_for(
            &mut store,
            &os,
            "make analysis",
            &format!("/tree-{run}"),
            run * 1000,
            run * 1000 + 300,
        );
    }
    let unit = (String::from(lane::WF_UNIT), String::from("4"));
    ran_as(
        &mut store,
        &os,
        "make analysis",
        "/work",
        (3000, 3500),
        0,
        BTreeMap::from([unit.clone()]),
    );
    for run in 0..3 {
        let from = run * 1000;
        ran_as(
            &mut store,
            &os,
            "make broken",
            "/work",
            (from, from + 300),
            2,
            BTreeMap::new(),
        );
        let attempt = (String::from(lane::WF_ATTEMPT), String::from("1"));
        let lane = BTreeMap::from([unit.clone(), attempt]);
        ran_as(
            &mut store,
            &os,
            "make gate",
            "/tree",
            (from, from + 300),
            0,
            lane,
        );
    }
    let shown = status(&mut store, &os, at(4000), None, &NO_SCOPES, None).unwrap();
    assert_eq!(shown.worth_caching.len(), 1);
    let text = crate::output::Render::human(&shown);
    assert!(
        text.contains(
            "worth caching, if a result depends only on its inputs (cache --help):\n  `make analysis` in /work ran 4 times in the last day, 5 minutes at the median\n"
        ),
        "{text}"
    );
    let later = status(
        &mut store,
        &os,
        at(4000 + 2 * 86_400),
        None,
        &NO_SCOPES,
        None,
    )
    .unwrap();
    assert!(later.worth_caching.is_empty());
}

#[test]
fn status_says_while_github_refuses_calls_until_when_none_is_made_and_nothing_once_it_is_over() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("github.json");
    let db = Db::new();
    let mut store = db.store();
    let mut shown = running_lanes(&mut store, 30);
    shown.with_github(Some(&file));
    assert!(shown.github.is_none());
    shown.with_github(None);
    assert!(shown.github.is_none());
    let mut calls = lane::GithubCalls::default();
    calls
        .refused(
            &lane::Backoff::default(),
            "GraphQL: API rate limit already exceeded for user ID 1.",
            at(0),
            || None,
        )
        .unwrap();
    std::fs::write(&file, serde_json::to_string(&calls).unwrap()).unwrap();
    assert!(!crate::output::Render::human(&shown).contains("GitHub"));
    assert!(
        serde_json::to_value(&shown)
            .unwrap()
            .get("github")
            .is_none()
    );
    shown.with_github(Some(&file));
    let line = shown.github.as_ref().unwrap();
    assert_eq!(
        (line.refused_at, line.until, line.refusals),
        (at(0), at(60), 1)
    );
    let text = crate::output::Render::human(&shown);
    let said = text.lines().next().unwrap();
    assert!(
        said.starts_with("GitHub refused a gh call for its rate limit at ")
            && said.contains("(GraphQL: API rate limit already exceeded for user ID 1.)")
            && said.contains("make no gh call until ")
            && said.ends_with("(1 refusal in a row)"),
        "{text}"
    );
    assert_eq!(
        serde_json::to_value(&shown).unwrap()["github"]["refusals"],
        json!(1)
    );
    let mut later = running_lanes(&mut store, 60);
    later.with_github(Some(&file));
    assert!(later.github.is_none());
}

#[test]
fn a_run_left_on_a_wf_build_older_than_the_migrated_schema_waits_on_the_owner_first_until_up_moves_it()
 {
    let db = Db::new();
    let (first, next) = (os::Build::of(b"first"), os::Build::of(b"next"));
    let shown = |store: &mut Store| {
        let shown = status(
            store,
            &test_services::Scripted::new(),
            at(9),
            None,
            &NO_SCOPES,
            Some(&next),
        )
        .unwrap();
        let json = serde_json::to_value(&shown).unwrap();
        assert_eq!(
            shown
                .faults
                .iter()
                .any(|fault| fault.key.starts_with("stranded:")),
            shown.needs_the_owner.stranded_run.is_some()
        );
        (
            json["needs_the_owner"]["stranded_run"].clone(),
            crate::output::Render::human(&shown),
        )
    };
    let mut store = db.store();
    let run = up(&mut store, 0);
    Runs::new(&mut store)
        .move_to_build(&run, &first, || at(1))
        .unwrap();
    let (stranded, text) = shown(&mut store);
    assert!(
        stranded.is_null() && text.starts_with("the installed wf build"),
        "a run on another wf build that understands this schema is healthy: up moves it when the operator likes: {text}"
    );
    drop(store);
    store::rewrite_as_of(&db.path, "effect_session_start").unwrap();
    let mut store =
        Store::open_to_move_the_run(&db.path, Uuid::from_u128(1), &mut |_| Ok(())).unwrap();
    assert!(store.migrated_on_open());
    let key = ask(&mut store, "deploy-key", "Which deploy key?", 2);
    add(&mut store, "deploy staging", std::slice::from_ref(&key), 3);
    let (stranded, text) = shown(&mut store);
    assert_eq!(
        stranded,
        json!({
            "run": run.id.0,
            "build": first.hex(),
            "build_schema": null,
            "schema": store::SCHEMA_VERSION,
        }),
        "{text}"
    );
    assert!(
        text.starts_with(&format!(
            "waits on the operator:\n  run {} is stranded on wf build {first}, which understands a schema below {}, while the state database is at schema {}: its keeper's unit, written by a wf build before keepers stopped on a newer schema, restarts that build every few seconds and fails each time, its lanes and lander are down, and sessions still running go unwatched. Run up --dry-run to see what each unit in flight does on this wf build, then up to move the run onto it; sessions are kept\n  q:deploy-key",
            run.id,
            store::SCHEMA_VERSION,
            store::SCHEMA_VERSION
        )),
        "a migration from a newer wf build strands the run's keeper on its pinned build, and status says so before anything else:\n{text}"
    );
    assert!(
        !text.contains("lanes and lander still run"),
        "a stranded run's lanes run nothing: {text}"
    );
    store
        .sql()
        .unwrap()
        .execute(
            "UPDATE run SET build_schema = ?1",
            [store::SCHEMA_VERSION - 1],
        )
        .unwrap();
    let (stranded, text) = shown(&mut store);
    assert_eq!(
        stranded["build_schema"],
        store::SCHEMA_VERSION - 1,
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "which understands schema {}, while the state database is at schema {}: its keeper stopped, its lanes",
            store::SCHEMA_VERSION - 1,
            store::SCHEMA_VERSION
        )),
        "a keeper unit that stops on a newer schema is not said to restart: {text}"
    );
    let run = Runs::new(&mut store).open_run().unwrap().unwrap();
    let moved = Runs::new(&mut store)
        .move_to_build(&run, &next, || at(4))
        .unwrap();
    let (stranded, text) = shown(&mut store);
    assert!(
        stranded.is_null() && !text.contains("stranded"),
        "once up's keeper moved the run onto the migrating wf build the warning is gone: {text}"
    );
    store
        .sql()
        .unwrap()
        .execute(
            "UPDATE run SET build = ?1, build_schema = ?2",
            rusqlite::params![first.hex(), store::SCHEMA_VERSION - 1],
        )
        .unwrap();
    let stranded_again = Runs::new(&mut store).get(moved.id).unwrap();
    assert!(
        stranded_again
            .stranded_below(store::SCHEMA_VERSION)
            .is_some()
    );
    assert!(
        Runs::new(&mut store)
            .close(&stranded_again, || at(5))
            .unwrap()
    );
    let (stranded, text) = shown(&mut store);
    assert!(
        stranded.is_null() && !text.contains("stranded"),
        "a run that was stopped and closed needs no keeper: {text}"
    );
}

#[test]
fn only_low_disk_asks_the_owner_to_free_space() {
    let db = Db::new();
    let mut store = db.store();
    let os = test_services::Scripted::new();
    let mut show = |disk| {
        os.set_disk(disk);
        let shown = status(&mut store, &os, at(0), None, &NO_SCOPES, None).unwrap();
        let text = crate::output::Render::human(&shown);
        assert_eq!(
            text.matches("disk at the state directory").count(),
            1,
            "{text}"
        );
        assert_eq!(
            shown.needs_the_owner.low_disk,
            text.starts_with("waits on the operator:\n  disk"),
            "{text}"
        );
        text
    };
    for (size, warning) in [(50_u64, 5_u64), (900, 20)] {
        let total = size << 30;
        let free = warning << 30;
        let enough = show(Ok(os::Disk { free, total }));
        assert!(
            enough.starts_with("nothing waits on the operator\ndisk"),
            "{enough}"
        );
        let low = show(Ok(os::Disk {
            free: free - 1,
            total,
        }));
        assert!(
            low.starts_with("waits on the operator:\n  disk")
                && low.contains("warning")
                && !low.contains("start jobs"),
            "{low}"
        );
    }
    let unknown = show(Err(String::from("unreadable")));
    assert!(
        unknown.contains("unknown (unreadable)")
            && unknown.starts_with("nothing waits on the operator"),
        "{unknown}"
    );
    assert!(
        os.calls()
            .contains(&test_services::Call::Disk(db._dir.path().to_owned()))
    );
}

fn issue_unit(store: &mut Store, number: u64, needs: &[On], second: i64) -> UnitId {
    Tracker::new(store)
        .ensure(
            &lane::issue_key("o/r", number),
            &NewUnit {
                title: &format!("#{number} task"),
                body: "",
                kind: "issue",
                needs,
                labels: &[String::from("wf")],
                ..NewUnit::default()
            },
            at(second),
        )
        .unwrap()
        .id()
}

fn listed_issues(numbers: &[u64], second: i64) -> super::Listed {
    super::Listed {
        repo: String::from("o/r"),
        label: String::from("wf"),
        kind: String::from("issue"),
        approved_by_others: None,
        listing: lane::Listing {
            at: at(second),
            issues: numbers
                .iter()
                .map(|n| {
                    lane::parse_issue(
                        "test",
                        &format!(r#"{{"number":{n},"state":"OPEN","title":"task {n}"}}"#),
                    )
                    .unwrap()
                })
                .collect(),
            complete: true,
        },
    }
}

fn logged(id: i64, second: i64, name: &str, fields: serde_json::Value) -> logdb::EventRow {
    logdb::EventRow {
        id,
        at_micros: at(second).as_microsecond(),
        level: String::from("INFO"),
        target: String::from("lane"),
        name: name.to_owned(),
        span: None,
        invocation: String::from("lane"),
        fields,
    }
}

#[test]
fn the_log_holds_an_issue_elsewhere_until_a_later_look_takes_it() {
    let held = super::queue::held_among(vec![
        logged(
            3,
            30,
            lane::ISSUE_TAKEN_EVENT,
            json!({"key": "github:o/r#1", "holder": "lane-2"}),
        ),
        logged(
            1,
            10,
            lane::HELD_ELSEWHERE_EVENT,
            json!({"key": "github:o/r#1", "pull_request": 7, "holder": "lane-1"}),
        ),
        logged(
            2,
            20,
            lane::HELD_ELSEWHERE_EVENT,
            json!({"key": "github:o/r#4", "pull_request": 9, "url": "https://example.com/9", "head": "other/4", "holder": "lane-1"}),
        ),
        logged(
            4,
            40,
            lane::BRANCH_HELD_ELSEWHERE_EVENT,
            json!({"key": "github:o/r#5", "branch": "wf/5", "why": "wf/5 was claimed elsewhere", "holder": "lane-3"}),
        ),
    ]);
    assert_eq!(
        held.iter()
            .map(|held| held.key.as_str())
            .collect::<Vec<_>>(),
        ["github:o/r#4", "github:o/r#5"],
        "a take after the held look lets the issue go"
    );
    assert_eq!(
        (held[0].pull_request, held[0].head.as_deref(), held[0].at),
        (Some(9), Some("other/4"), at(20))
    );
    assert_eq!(held[1].why.as_deref(), Some("wf/5 was claimed elsewhere"));
}

#[test]
fn status_tells_takeable_waiting_held_and_stale_queued_units_apart_and_why_a_lane_idles() {
    let db = Db::new();
    let mut store = db.store();
    let takeable = issue_unit(&mut store, 1, &[], 1);
    let stale = issue_unit(&mut store, 2, &[], 2);
    let held = issue_unit(&mut store, 4, &[], 3);
    let waiting = issue_unit(&mut store, 3, &[On::Unit(held)], 4);
    let stale_waiting = issue_unit(&mut store, 8, &[On::Unit(stale)], 5);
    let os = test_services::Scripted::new();
    let mut shown = status(&mut store, &os, at(9), None, &NO_SCOPES, None).unwrap();
    assert_eq!(
        (
            shown.queue.queued.takeable,
            shown.queue.queued.waiting,
            shown.queue.queued.stale
        ),
        (3, 2, 0),
        "with no GitHub listing nothing is called stale or held"
    );
    let seen = super::QueueSeen {
        lists_all_work: false,
        listed: vec![listed_issues(&[1, 3, 4, 5, 6], 8)],
        unknown: Vec::new(),
        held: vec![
            super::queue::HeldSeen {
                key: lane::issue_key("o/r", 4),
                pull_request: Some(9),
                url: None,
                head: Some(String::from("other/4")),
                permission_unknown: None,
                why: None,
                by: String::from("lane-1"),
                at: at(7),
            },
            super::queue::HeldSeen {
                key: lane::issue_key("o/r", 5),
                pull_request: Some(11),
                url: None,
                head: None,
                permission_unknown: None,
                why: None,
                by: String::from("lane-2"),
                at: at(7),
            },
        ],
        assigned_elsewhere: Default::default(),
        issue_kinds: Vec::new(),
        from_earlier: false,
        held_by_level: tracker::HeldByLevel::default(),
    };
    let queue = super::queue(&mut store, at(9), &seen).unwrap();
    assert_eq!(
        queue.queued,
        super::queue::QueuedCounts {
            takeable: 1,
            waiting: 1,
            held_elsewhere: 1,
            stale: 2,
            under_their_level: 0,
            kept_for_sessions: 0,
        }
    );
    assert_eq!(queue.takeable[0].unit, takeable);
    assert_eq!(queue.waiting, [waiting]);
    assert_eq!(
        queue.stale.iter().map(|line| line.unit).collect::<Vec<_>>(),
        [stale, stale_waiting],
        "a unit whose issue is gone from the list is stale even while it waits"
    );
    assert_eq!(
        queue
            .held_elsewhere
            .iter()
            .map(|line| (line.unit, line.pull_request))
            .collect::<Vec<_>>(),
        [(Some(held), Some(9)), (None, Some(11))]
    );
    assert_eq!(
        queue
            .new
            .iter()
            .map(|line| line.key.as_str())
            .collect::<Vec<_>>(),
        ["github:o/r#6"]
    );
    shown.lanes = vec![
        super::LaneLine {
            issue_people: None,
            lane: String::from("lane-1"),
            running: true,
            job: None,
            unit: None,
            attempt: None,
            step: None,
            since: None,
            step_job: None,
            left_down: None,
            next_try: None,
            idle: None,
        },
        super::LaneLine {
            issue_people: None,
            lane: String::from("lane-2"),
            running: true,
            job: None,
            unit: Some(takeable.0),
            attempt: Some(1),
            step: None,
            since: None,
            step_job: None,
            left_down: None,
            next_try: None,
            idle: None,
        },
    ];
    shown.with_queue(queue.clone());
    assert_eq!(
        shown.lanes[0].idle.as_deref(),
        Some(
            "1 queued unit is takeable and 1 listed issue has no unit yet: a lane takes one at its next look unless a wait below holds it"
        )
    );
    assert_eq!(shown.lanes[1].idle, None, "a lane with a unit is not idle");
    let mut taken = queue;
    taken.takeable.clear();
    taken.queued.takeable = 0;
    taken.new.clear();
    shown.with_queue(taken);
    assert_eq!(
        shown.lanes[0].idle.as_deref(),
        Some("nothing to take: 2 held elsewhere, 1 waiting on prerequisites, 2 stale")
    );
    let text = crate::output::Render::human(&shown);
    assert!(
        text.contains("  lane-1: running, idle: nothing to take: 2 held elsewhere"),
        "{text}"
    );
    assert!(
        text.contains("queued: 4 units: 0 takeable now, 1 waiting on prerequisites, 1 held elsewhere, 2 stale\n"),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "  held elsewhere: unit {held} \"#4 task\": pull request #9 from other/4 closes it (seen by lane-1 at "
        )),
        "{text}"
    );
    assert!(
        text.contains(
            "  held elsewhere: github:o/r#5 \"task 5\", no unit here: pull request #11 closes it"
        ),
        "{text}"
    );
    assert!(
        text.contains(&format!("    unit {stale} \"#2 task\" (github:o/r#2), kept even if its issue is closed, because unit {stale_waiting} needs it\n    unit {stale_waiting} \"#8 task\" (github:o/r#8)\n")),
        "{text}"
    );
    let json = serde_json::to_value(&shown).unwrap();
    assert_eq!(json["counts"]["queued"], json!(5));
    assert_eq!(json["queue"]["queued"]["stale"], json!(2));
    assert_eq!(json["lanes"][0]["idle"], json!(shown.lanes[0].idle));
    assert!(json["lanes"][1].get("idle").is_none());
}

#[test]
fn status_dates_even_an_empty_listing_from_the_last_confirmation() {
    let db = Db::new();
    let seen = super::QueueSeen {
        listed: vec![listed_issues(&[], 8)],
        ..super::QueueSeen::default()
    };
    let queue = super::queue(&mut db.store(), at(25), &seen).unwrap();
    let mut text = String::new();
    queue.human(&mut text);
    assert!(
        text.contains("GitHub last confirmed the wf listing for o/r 17s ago"),
        "{text}"
    );
    let shown = serde_json::to_value(queue).unwrap();
    assert_eq!(shown["listed"][0]["age_seconds"], 17);
    assert_eq!(shown["listed"][0]["at"], json!(at(8)));
}

#[test]
fn status_shows_issues_in_the_order_lanes_take_them() {
    let db = Db::new();
    let mut store = db.store();
    let third = issue_unit(&mut store, 3, &[], 1);
    let second = issue_unit(&mut store, 2, &[], 2);
    let ninth = issue_unit(&mut store, 9, &[], 3);
    let first = issue_unit(&mut store, 1, &[], 4);
    let mut tracker = Tracker::new(&mut store);
    tracker.prioritize(ninth, 10, at(5)).unwrap();
    tracker.prioritize(first, -1, at(5)).unwrap();
    let seen = super::QueueSeen {
        listed: vec![listed_issues(&[1, 2, 3, 4, 9], 8)],
        issue_kinds: vec![String::from("issue")],
        ..super::QueueSeen::default()
    };
    let queue = super::queue(&mut store, at(9), &seen).unwrap();
    assert_eq!(
        queue
            .takeable
            .iter()
            .map(|line| line.unit)
            .collect::<Vec<_>>(),
        [ninth, second, third, first]
    );
    let mut text = String::new();
    queue.human(&mut text);
    let order = format!(
        "  lanes take o/r issues labelled wf in this order:\n    #9 \"task\" (unit {ninth}, priority 10)\n    #2 \"task\" (unit {second})\n    #3 \"task\" (unit {third})\n    #4 \"task 4\"\n    #1 \"task\" (unit {first}, priority -1)\n"
    );
    assert!(text.contains(&order), "{text}");
}

#[test]
fn status_shows_the_priority_of_an_issue_with_no_unit_or_only_a_dropped_one_at_once() {
    let db = Db::new();
    let mut store = db.store();
    let first = issue_unit(&mut store, 1, &[], 1);
    let dropped = issue_unit(&mut store, 3, &[], 1);
    let mut tracker = Tracker::new(&mut store);
    tracker.prioritize(dropped, 50, at(1)).unwrap();
    tracker.drop_unit(dropped, "", at(2)).unwrap();
    let seen = super::QueueSeen {
        listed: vec![listed_issues(&[1, 2, 3, 4], 8)],
        issue_kinds: vec![String::from("issue")],
        ..super::QueueSeen::default()
    };
    let order = |store: &mut Store| {
        let queue = super::queue(store, at(9), &seen).unwrap();
        let mut text = String::new();
        queue.human(&mut text);
        let after = text.split_once("in this order:\n").unwrap().1;
        after
            .lines()
            .take(4)
            .map(|line| line.trim().to_owned())
            .collect::<Vec<_>>()
    };
    let of_first = format!("#1 \"task\" (unit {first})");
    assert_eq!(
        order(&mut store),
        [
            of_first.as_str(),
            "#2 \"task 2\"",
            "#3 \"task 3\"",
            "#4 \"task 4\""
        ]
    );
    for number in [3, 4] {
        Tracker::new(&mut store)
            .prioritize_issue(
                &lane::issue_key("o/r", number),
                tracker::NewPriority::First,
                at(9),
            )
            .unwrap();
    }
    assert_eq!(
        order(&mut store),
        [
            "#4 \"task 4\" (priority 2)",
            "#3 \"task 3\" (priority 1)",
            of_first.as_str(),
            "#2 \"task 2\""
        ]
    );
}

#[test]
fn tracker_list_orders_a_factorys_issue_units_by_number_and_leaves_the_rest_in_place() {
    let db = Db::new();
    let mut store = db.store();
    let third = issue_unit(&mut store, 3, &[], 1);
    let plain = Tracker::new(&mut store)
        .add("plain", "", "chore", at(2))
        .unwrap();
    let second = issue_unit(&mut store, 2, &[], 3);
    let ninth = issue_unit(&mut store, 9, &[], 4);
    Tracker::new(&mut store)
        .prioritize(ninth, 10, at(5))
        .unwrap();
    let mut listed = |issue_kinds: &[String]| -> Vec<UnitId> {
        let units = Tracker::new(&mut store).list(None).unwrap();
        lane::in_lane_order(units, issue_kinds)
            .into_iter()
            .map(|unit| unit.id)
            .collect()
    };
    assert_eq!(
        listed(&[String::from("issue")]),
        [ninth, second, plain, third]
    );
    assert_eq!(
        listed(&[]),
        [ninth, third, plain, second],
        "without an issue lane the queue goes by age"
    );
}

#[test]
fn a_listing_cut_short_calls_nothing_stale_and_names_the_limit() {
    let db = Db::new();
    let mut store = db.store();
    issue_unit(&mut store, 500, &[], 1);
    let mut cut_short = listed_issues(&[1, 2, 3], 8);
    cut_short.listing.complete = false;
    let seen = super::QueueSeen {
        listed: vec![cut_short],
        ..super::QueueSeen::default()
    };
    let queue = super::queue(&mut store, at(9), &seen).unwrap();
    assert_eq!(queue.queued.stale, 0);
    assert_eq!(queue.queued.takeable, 1);
    assert!(!queue.listed[0].complete);
    assert!(
        queue.unknown[0].contains("oldest 3 open issues")
            && queue.unknown[0].contains(&format!("{} pages", lane::ISSUE_PAGES_LIMIT)),
        "{:?}",
        queue.unknown
    );
    let mut seen = seen;
    seen.listed[0].approved_by_others = Some([2].into());
    let queue = super::queue(&mut store, at(9), &seen).unwrap();
    assert!(queue.not_all_read);
    assert!(queue.unknown[0].contains("count approved by others may be incomplete"));
    assert_eq!(queue.approved_by_others.len(), 1);
}

#[test]
fn an_issue_held_back_by_its_blockers_is_not_called_takeable_and_leaves_a_lane_nothing_to_take() {
    let db = Db::new();
    let mut store = db.store();
    let held_back = issue_unit(&mut store, 3, &[], 1);
    std::fs::write(
        store.state_dir().join(crate::issue_needs::ISSUE_WAITS),
        json!([
            "o/r#7 waits on other/x#2 (open)",
            "o/r#3 waits on #5 (cannot verify prerequisite)"
        ])
        .to_string(),
    )
    .unwrap();
    let seen = super::QueueSeen {
        listed: vec![listed_issues(&[3, 7], 8)],
        ..super::QueueSeen::default()
    };
    let queue = super::queue(&mut store, at(9), &seen).unwrap();
    assert!(
        queue.new.is_empty(),
        "reconcile makes no unit for a held-back issue and no lane takes it: {:?}",
        queue.new
    );
    assert_eq!(
        queue.held_back,
        [super::queue::HeldBackLine {
            key: lane::issue_key("o/r", 7),
            title: String::from("task 7"),
            why: String::from("other/x#2 (open)"),
            parked: None,
            on: vec![String::from("other/x#2 (open)")],
        }]
    );
    assert_eq!((queue.queued.takeable, queue.queued.waiting), (0, 1));
    assert_eq!(queue.waiting, [held_back]);
    assert_eq!(
        queue.idle_because(&tracker::LabelFilter::default()),
        "nothing to take: 1 waiting on prerequisites, 1 listed issue held back"
    );
    let mut text = String::new();
    queue.human(&mut text);
    assert!(
        text.contains(
            "  listed on GitHub, held back with no unit: github:o/r#7 \"task 7\" waits on other/x#2 (open)\n"
        ),
        "{text}"
    );
}

#[test]
fn a_parked_issue_is_still_listed_and_shown_held_back_with_who_parked_it_and_why() {
    let db = Db::new();
    let mut store = db.store();
    let waits: Vec<String> = (1..=5)
        .map(|n| format!("o/r#{n} waits on #101 (open)"))
        .collect();
    std::fs::write(
        store.state_dir().join(crate::issue_needs::ISSUE_WAITS),
        json!(waits).to_string(),
    )
    .unwrap();
    let acting = tracker::Acting::new("overseer-1", "it waits for tomorrow").unwrap();
    let until = at(9) + SignedDuration::from_hours(12);
    Tracker::new(&mut store)
        .acting(&acting)
        .park_issue(&lane::issue_key("o/r", 7), Some(until), at(8))
        .unwrap();
    let seen = super::QueueSeen {
        listed: vec![listed_issues(&[1, 2, 3, 4, 5, 7, 8], 8)],
        held: vec![super::HeldSeen {
            key: lane::issue_key("o/r", 7),
            pull_request: Some(70),
            url: None,
            head: None,
            permission_unknown: None,
            why: None,
            by: String::from("lane-1"),
            at: at(7),
        }],
        ..super::QueueSeen::default()
    };
    let queue = super::queue(&mut store, at(9), &seen).unwrap();
    assert_eq!(queue.listed[0].open, 7, "it is still counted");
    assert_eq!(queue.held_back.len(), 6);
    let new: Vec<&str> = queue.new.iter().map(|line| line.key.as_str()).collect();
    assert_eq!(new, ["github:o/r#8"]);
    let mut text = String::new();
    queue.human(&mut text);
    let line = text
        .lines()
        .find(|line| line.contains("github:o/r#7"))
        .unwrap_or_else(|| panic!("{text}"));
    for says in [
        "listed on GitHub, held back with no unit",
        "\"task 7\" is parked on this machine by overseer-1",
        "until ",
        ": it waits for tomorrow",
    ] {
        assert!(line.contains(says), "{says:?} is not in {line}");
    }
    assert!(text.contains("Of all 5, 5 wait on #101"), "{text}");
    let json = serde_json::to_value(&queue).unwrap();
    assert_eq!(json["held_back"][5]["parked"]["by"], "overseer-1");
    assert_eq!(json["held_back"][0].get("parked"), None);

    assert!(queue.held_elsewhere.is_empty(), "{text}");

    let seen = super::QueueSeen {
        held: Vec::new(),
        ..seen
    };
    let back = super::queue(&mut store, until, &seen).unwrap();
    assert_eq!(back.held_back.len(), 5);
    assert_eq!(back.new.len(), 2);
}

fn status_with_listed(store: &mut Store, numbers: &[u64]) -> super::Status {
    let os = test_services::Scripted::new();
    let mut shown = status(store, &os, at(9), None, &NO_SCOPES, None).unwrap();
    let seen = super::QueueSeen {
        listed: vec![listed_issues(numbers, 8)],
        issue_kinds: vec![String::from("issue")],
        ..super::QueueSeen::default()
    };
    shown.with_queue(super::queue(store, at(9), &seen).unwrap());
    shown
}

#[test]
fn a_longer_list_of_issues_with_no_unit_adds_no_line_and_json_still_lists_each() {
    let shown_with = |count: u64| {
        let db = Db::new();
        status_with_listed(&mut db.store(), &(1..=count).collect::<Vec<_>>())
    };
    let (few, many) = (shown_with(20), shown_with(200));
    let lines = |shown: &super::Status| crate::output::Render::human(shown).lines().count();
    assert_eq!(lines(&many), lines(&few));
    let text = crate::output::Render::human(&many);
    assert!(
        text.contains("  listed on GitHub with no unit yet: 200 issues"),
        "{text}"
    );
    assert!(text.contains("    190 more\n"), "{text}");
    let json = serde_json::to_value(&many).unwrap();
    assert_eq!(json["queue"]["new"].as_array().unwrap().len(), 200);
    assert_eq!(json["queue"]["new"][199]["title"], "task 200");
}

#[test]
fn the_titles_shown_are_the_first_in_the_lanes_order_whatever_their_numbers() {
    let db = Db::new();
    let mut store = db.store();
    let urgent = issue_unit(&mut store, 15, &[], 1);
    Tracker::new(&mut store)
        .prioritize(urgent, 10, at(1))
        .unwrap();
    let shown = status_with_listed(&mut store, &(1..=20).collect::<Vec<_>>());
    let text = crate::output::Render::human(&shown);
    let first = format!("in this order:\n    #15 \"task\" (unit {urgent}, priority 10)\n    #1 ");
    assert!(text.contains(&first), "{text}");
    assert!(text.contains("\"task 9\""), "{text}");
    assert!(!text.contains("\"task 10\""), "{text}");
}

#[test]
fn many_held_back_issues_are_counted_by_what_they_wait_on_and_json_still_lists_each() {
    let db = Db::new();
    let mut store = db.store();
    let waits: Vec<String> = (1..=30)
        .map(|n| {
            let blocker = if n <= 20 { 101 } else { 102 };
            format!("o/r#{n} waits on #{blocker} (open)")
        })
        .collect();
    std::fs::write(
        store.state_dir().join(crate::issue_needs::ISSUE_WAITS),
        json!(waits).to_string(),
    )
    .unwrap();
    let numbers: Vec<u64> = (1..=30).collect();
    let shown = status_with_listed(&mut store, &numbers);
    let text = crate::output::Render::human(&shown);
    assert!(
        text.contains("  listed on GitHub, held back with no unit: github:o/r#3 \"task 3\" waits on #101 (open)\n  listed on GitHub, held back with no unit: 27 more, each in queue.held_back of `status --json`. Of all 30, 20 wait on #101 (open); 10 wait on #102 (open)\n"),
        "{text}"
    );
    assert_eq!(
        text.matches("waits on #10").count(),
        3,
        "no other part of status prints each of them again: {text}"
    );
    let json = serde_json::to_value(&shown).unwrap();
    assert_eq!(json["queue"]["held_back"].as_array().unwrap().len(), 30);
    assert_eq!(json["waits"]["issues"], json!(waits));

    let unread = status_with_listed(&mut store, &[]);
    let text = crate::output::Render::human(&unread);
    assert!(
        text.contains("waits:\n  o/r#1 waits on #101 (open)\n"),
        "{text}"
    );
    assert!(
        text.contains("  issues that wait: 27 more, each in waits.issues of `status --json`. Of all 30, 20 wait on #101 (open); 10 wait on #102 (open)\n"),
        "{text}"
    );
}

#[test]
fn status_names_each_exempt_issue_with_who_exempted_it_and_why_whether_or_not_it_has_a_unit() {
    let db = Db::new();
    let mut store = db.store();
    let unit = issue_unit(&mut store, 3, &[], 1);
    for (number, second) in [(3, 2), (7, 3), (8, 4), (9, 20)] {
        Tracker::new(&mut store)
            .acting(&tracker::Acting::new("overseer-1", "it ends the conflicts").unwrap())
            .exempt(&lane::issue_key("o/r", number), at(second))
            .unwrap();
    }
    let seen = super::QueueSeen {
        listed: vec![listed_issues(&[3, 7], 8)],
        ..super::QueueSeen::default()
    };
    let queue = super::queue(&mut store, at(21), &seen).unwrap();
    let mut text = String::new();
    queue.human(&mut text);
    let said = |second: i64| {
        format!(
            "by overseer-1 since {}: it ends the conflicts",
            at(second)
                .to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%d %H:%M")
        )
    };
    let lines = format!(
        "exempt from the factory's hold:\n  unit {unit} \"#3 task\", {}\n  github:o/r#7 \"task 7\", {}\n  github:o/r#8, {}. GitHub no longer lists it for the lanes: `tracker unexempt` clears this\n  github:o/r#9, {}\n",
        said(2),
        said(3),
        said(4),
        said(20)
    );
    assert!(text.ends_with(&lines), "{text}");
    let shown = serde_json::to_value(&queue).unwrap();
    assert_eq!(shown["exempt"][1]["key"], "github:o/r#7");
    assert_eq!(shown["exempt"][1]["by"], "overseer-1");
}

#[test]
fn a_unit_made_after_the_listing_was_saved_is_not_stale() {
    let db = Db::new();
    let mut store = db.store();
    let before = issue_unit(&mut store, 1, &[], 5);
    let after = issue_unit(&mut store, 2, &[], 12);
    let seen = super::QueueSeen {
        listed: vec![listed_issues(&[], 10)],
        ..super::QueueSeen::default()
    };
    let queue = super::queue(&mut store, at(13), &seen).unwrap();
    assert_eq!(
        queue.stale.iter().map(|line| line.unit).collect::<Vec<_>>(),
        [before]
    );
    assert_eq!(
        queue
            .takeable
            .iter()
            .map(|line| line.unit)
            .collect::<Vec<_>>(),
        [after],
        "a listing saved before the unit was made cannot show its issue"
    );
}

#[test]
fn a_unit_is_checked_only_against_the_listing_of_its_own_label() {
    let db = Db::new();
    let mut store = db.store();
    let unit = issue_unit(&mut store, 1, &[], 1);
    let other = super::Listed {
        label: String::from("other"),
        ..listed_issues(&[], 8)
    };
    let seen = super::QueueSeen {
        listed: vec![other.clone()],
        ..super::QueueSeen::default()
    };
    let queue = super::queue(&mut store, at(9), &seen).unwrap();
    assert_eq!(
        (queue.queued.stale, queue.queued.takeable),
        (0, 1),
        "an issue missing from another label's listing is not stale"
    );
    let seen = super::QueueSeen {
        listed: vec![other, listed_issues(&[], 8)],
        ..super::QueueSeen::default()
    };
    let queue = super::queue(&mut store, at(9), &seen).unwrap();
    assert_eq!(
        queue.stale.iter().map(|line| line.unit).collect::<Vec<_>>(),
        [unit]
    );
}

#[test]
fn status_names_the_provider_that_cannot_serve_why_and_when_its_lanes_claim_again() {
    let db = Db::new();
    let mut store = db.store();
    let why = "codex: the provider could not serve a session (at capacity)";
    LaneWaits::new(&mut store)
        .paused_for_usage("lane-1", at(69), why, || at(9))
        .unwrap();
    let text = crate::output::Render::human(&running_lanes(&mut store, 10));
    let until = super::clock_time(at(69));
    assert!(
        text.contains(&format!("lane-1 claims nothing until {until}: {why}\n")),
        "{text}"
    );
}

#[test]
fn status_says_when_the_next_try_of_a_plan_that_refuses_sessions_is_whether_or_not_a_lane_waits() {
    let db = Db::new();
    let mut store = db.store();
    let file = db._dir.path().join("usage.json");
    let resets_at = at(96 * 3600);
    let limits = lane::RateLimits {
        five_hour: None,
        seven_day: Some(lane::Window {
            used_percent: 100,
            resets_at,
            refused: true,
        }),
    };
    lane::take_reading(lane::Plan::Claude, &file, &limits, at(5), at(5)).unwrap();
    let why = lane::read_usage(&file).pause(at(10), 8).unwrap().why;
    let next = at(5) + lane::PLAN_TRY_EVERY;
    let says = crate::usage::next_try(&super::clock_time(next));
    let until = super::clock_time(resets_at);
    let shown_for = |store: &mut Store, plans: &[lane::Plan]| {
        let mut shown = running_lanes(store, 10);
        shown.with_plans(at_8_percent(plans), Some(&file));
        let text = crate::output::Render::human(&shown);
        assert_eq!(text.matches(&says).count(), 1, "{text}");
        assert!(!text.contains("claude is free"), "{text}");
        let json = serde_json::to_value(&shown.waits).unwrap();
        assert_eq!(
            json["usage"][0],
            json!({
                "provider": "claude",
                "until": resets_at,
                "why": format!("claude: {why}"),
                "next_try": next,
            })
        );
        text
    };
    let one = [lane::Plan::Claude];
    let two = [lane::Plan::Claude, lane::Plan::Codex];
    let no_lane_waits =
        format!("  claude is paused until {until}, and no lane waits for it: {why}\n");
    let text = shown_for(&mut store, &one);
    assert!(
        text.contains(&format!("waits:\n{no_lane_waits}  {says}\n")),
        "{text}"
    );
    let text = shown_for(&mut store, &two);
    assert!(
        text.contains(&format!(
            "providers:\n{no_lane_waits}    {says}\n  codex is free\n"
        )),
        "{text}"
    );
    LaneWaits::new(&mut store)
        .paused_for_usage("lane-1", resets_at, &format!("claude: {why}"), || at(9))
        .unwrap();
    for plans in [&one[..], &two[..]] {
        let text = shown_for(&mut store, plans);
        assert!(!text.contains("no lane waits for it"), "{text}");
    }
}

#[test]
fn status_gives_each_provider_its_own_end_and_names_the_unit_a_paused_lane_holds() {
    let db = Db::new();
    let mut store = db.store();
    let unit = add(&mut store, "Repair parser", &[], 1);
    assert_eq!(claim(&mut store, 2).unit.id, unit);
    let mut waits = LaneWaits::new(&mut store);
    waits
        .paused_for_usage("lane-1", at(600), "codex: at capacity", || at(9))
        .unwrap();
    waits
        .paused_for_usage("lane-2", at(7200), "claude: 5% is left", || at(9))
        .unwrap();
    let mut shown = running_lanes(&mut store, 10);
    shown.with_plans(at_8_percent(&[lane::Plan::Claude, lane::Plan::Codex]), None);
    let text = crate::output::Render::human(&shown);
    let expected = format!(
        "providers:\n  claude is waited for until {}: 5% is left\n    lane-2 takes no new claim until then\n  codex is waited for until {}: at capacity\n    lane-1 holds Repair parser ({unit}) and starts no session on it until then\n",
        super::clock_time(at(7200)),
        super::clock_time(at(600)),
    );
    assert!(text.contains(&expected), "{text}");
    assert!(!text.contains("nothing until"), "{text}");
    let shown = serde_json::to_value(&shown.waits).unwrap();
    assert_eq!(
        shown["usage"],
        json!([
            { "provider": "claude", "until": at(7200), "why": "claude: 5% is left" },
            { "provider": "codex", "until": at(600), "why": "codex: at capacity" },
        ])
    );
    assert_eq!(shown["paused"][0]["provider"], "codex");
    assert_eq!(shown["paused"][0]["unit"], unit.0);
    assert_eq!(shown["paused"][1]["provider"], "claude");
    assert_eq!(shown["paused"][1]["unit"], serde_json::Value::Null);
}

#[test]
fn lanes_on_one_provider_that_wait_until_different_times_each_show_their_own() {
    let db = Db::new();
    let mut store = db.store();
    let mut waits = LaneWaits::new(&mut store);
    for (lane, until) in [("lane-1", 600), ("lane-2", 7200)] {
        waits
            .paused_for_usage(lane, at(until), "codex: at capacity", || at(9))
            .unwrap();
    }
    let mut shown = running_lanes(&mut store, 10);
    shown.with_plans(at_8_percent(&[lane::Plan::Claude, lane::Plan::Codex]), None);
    let text = crate::output::Render::human(&shown);
    let expected = format!(
        "providers:\n  claude is free\n  codex is waited for until {}: at capacity\n    lane-1 takes no new claim until {}\n    lane-2 takes no new claim until then\n",
        super::clock_time(at(7200)),
        super::clock_time(at(600)),
    );
    assert!(text.contains(&expected), "{text}");
}

#[test]
fn a_factory_on_one_plan_shows_no_providers_and_a_lane_that_holds_a_unit_is_not_said_to_claim_nothing()
 {
    let db = Db::new();
    let mut store = db.store();
    let unit = add(&mut store, "Repair parser", &[], 1);
    claim(&mut store, 2);
    let show = |store: &mut Store| {
        let mut shown = running_lanes(store, 10);
        shown.with_plans(at_8_percent(&[lane::Plan::Claude]), None);
        crate::output::Render::human(&shown)
    };
    let calm = show(&mut store);
    assert!(
        !calm.contains("providers:") && !calm.contains("claude is free"),
        "{calm}"
    );
    for lane in ["lane-1", "lane-2"] {
        LaneWaits::new(&mut store)
            .paused_for_usage(lane, at(600), "claude: 5% is left", || at(9))
            .unwrap();
    }
    let until = super::clock_time(at(600));
    let text = show(&mut store);
    assert!(
        text.contains(&format!(
            "waits:\n  2 lanes wait until {until}: claude: 5% is left\n    lane-1 holds Repair parser ({unit}) and starts no session on it\n    lane-2 takes no new claim\n"
        )),
        "{text}"
    );
}

#[test]
fn lanes_that_wait_for_one_missing_program_name_it_once_whether_or_not_they_hold_a_unit() {
    let db = Db::new();
    let mut store = db.store();
    let why = format!(
        "{}: agent, missing since 2026-01-01T00:00:00Z",
        tracker::PROGRAM_MISSING_ENDED
    );
    for (title, lane) in [("Repair parser", "lane-1"), ("Repair printer", "lane-2")] {
        add(&mut store, title, &[], 1);
        Tracker::new(&mut store)
            .claim(lane, SignedDuration::from_mins(10), at(2))
            .unwrap()
            .unwrap();
        LaneWaits::new(&mut store)
            .paused_for_usage(lane, at(600), &why, || at(9))
            .unwrap();
    }
    LaneWaits::new(&mut store)
        .paused_for_usage("lane-3", at(600), &why, || at(9))
        .unwrap();
    let text = crate::output::Render::human(&running_lanes(&mut store, 10));
    let until = super::clock_time(at(600));
    assert!(
        text.contains(&format!(
            "  3 lanes wait until {until}: {why}\n    lane-1 holds Repair parser"
        )),
        "{text}"
    );
    assert!(text.contains("    lane-3 takes no new claim\n"), "{text}");
    assert_eq!(text.matches(&why).count(), 1, "{text}");
}

fn running_lanes(store: &mut Store, second: i64) -> super::Status {
    let os = test_services::Scripted::new();
    os.set_disk(Ok(os::Disk {
        free: 100,
        total: 100,
    }));
    let mut shown = status(store, &os, at(second), None, &NO_SCOPES, None).unwrap();
    for lane in &mut shown.lanes {
        lane.running = true;
    }
    shown.with_queue(shown.queue.clone());
    shown
}

#[test]
fn mine_counts_issues_approved_by_others_without_listing_them_even_when_queued_or_blocked() {
    let db = Db::new();
    let mut store = db.store();
    Runs::new(&mut store)
        .up(
            &Up {
                lanes: Some(1),
                mine: Some(true),
                ..Up::default()
            },
            at(1),
        )
        .unwrap();
    issue_unit(&mut store, 3, &[], 2);
    std::fs::write(
        store.state_dir().join(crate::issue_needs::ISSUE_WAITS),
        json!(["o/r#7 waits on other/x#2 (open)"]).to_string(),
    )
    .unwrap();
    let mut shown = running_lanes(&mut store, 661);
    let seen = super::QueueSeen {
        listed: vec![super::Listed {
            approved_by_others: Some(BTreeSet::from([3, 7])),
            ..listed_issues(&[3, 7], 660)
        }],
        lists_all_work: true,
        ..Default::default()
    };
    shown.with_queue(super::queue(&mut store, at(661), &seen).unwrap());
    assert_eq!(
        shown.lanes[0].idle.as_deref(),
        Some("nothing to take: 2 issues approved by others")
    );
    assert!(shown.queue.next.is_empty());
    assert!(shown.faults.is_empty(), "{:?}", shown.faults);
    let status = serde_json::to_value(&shown).unwrap();
    assert_eq!(status["run"]["mine"], true);
    assert_eq!(status["queue"]["approved_by_others"], 2);
    let text = crate::output::Render::human(&shown);
    assert!(text.contains("--mine"), "{text}");
    for output in [text, status.to_string()] {
        assert!(
            !output.contains("o/r#7") && !output.contains("o/r#3"),
            "{output}"
        );
    }
}

#[test]
fn idle_with_work_names_only_work_the_run_can_take() {
    let db = Db::new();
    let mut store = db.store();
    add(&mut store, "Repair parser", &[], 0);
    Runs::new(&mut store)
        .up(
            &Up {
                lanes: Some(2),
                only: Only::Labels(vec!["docs".into()]),
                ..Up::default()
            },
            at(1),
        )
        .unwrap();
    let mut shown = running_lanes(&mut store, 661);
    assert!(
        shown.faults.is_empty(),
        "ignore unlabelled work under --only docs"
    );

    let mut seen = super::QueueSeen {
        listed: vec![listed_issues(&[41], 660)],
        ..Default::default()
    };
    shown.with_queue(super::queue(&mut store, at(661), &seen).unwrap());
    assert!(
        shown.faults.is_empty(),
        "ignore issues listed under other labels"
    );
    assert_eq!(
        shown.lanes[0].idle.as_deref(),
        Some(
            "nothing to take: 1 queued unit under labels this run does not take (+docs), 1 listed issue under labels this run does not take (+docs)"
        ),
        "say that the run's labels leave the lane idle"
    );
    assert!(
        shown.queue.next.is_empty(),
        "lanes take none of the issues under other labels"
    );
    seen.listed.push(super::Listed {
        label: "docs".into(),
        ..listed_issues(&[42], 660)
    });
    shown.with_queue(super::queue(&mut store, at(661), &seen).unwrap());
    assert_eq!(shown.faults.len(), 1);
    assert!(shown.faults[0].reason.contains("github:o/r#42"));
    assert_eq!(
        shown.lanes[0].idle.as_deref(),
        Some(
            "1 listed issue has no unit yet: a lane takes one at its next look unless a wait below holds it"
        ),
        "count only the issue the run takes"
    );
    assert_eq!(
        shown
            .queue
            .next
            .iter()
            .flat_map(|next| &next.issues)
            .map(|issue| issue.number)
            .collect::<Vec<_>>(),
        [42],
        "order only the issues the run takes"
    );

    let docs = Tracker::new(&mut store)
        .add_unit(
            &NewUnit {
                title: "Update guide",
                kind: "unit",
                labels: &["docs".into()],
                ..NewUnit::default()
            },
            at(662),
        )
        .unwrap();
    let shown = running_lanes(&mut store, 1322);
    assert_eq!(shown.faults.len(), 1);
    assert_eq!(shown.faults[0].key, "idle_with_work");
    assert!(
        shown.faults[0]
            .reason
            .contains(&format!(r#""Update guide" (unit {docs})"#)),
        "name the first unit matching --only docs"
    );
}

#[test]
fn work_passed_over_for_its_pause_level_is_shown_with_why_and_makes_no_lane_faulty() {
    let db = Db::new();
    let mut store = db.store();
    let unit = add(&mut store, "Repair parser", &[], 0);
    let one_lane = Up {
        lanes: Some(1),
        ..Up::default()
    };
    Runs::new(&mut store).up(&one_lane, at(1)).unwrap();
    let mut shown = running_lanes(&mut store, 5000);
    let faulty = |shown: &super::Status| !shown.faults.is_empty();
    let mut seen = super::QueueSeen {
        listed: vec![listed_issues(&[41], 4990)],
        lists_all_work: true,
        ..Default::default()
    };
    shown.with_queue(super::queue(&mut store, at(5000), &seen).unwrap());
    assert!(faulty(&shown), "idle beside work it could take");

    let why = Some(String::from("20% is left, under the 50%"));
    seen.held_by_level.units.insert(unit, why.clone());
    seen.held_by_level
        .kinds
        .insert(seen.listed[0].kind.clone(), why);
    shown.with_queue(super::queue(&mut store, at(5000), &seen).unwrap());
    assert!(!faulty(&shown), "{:?}", shown.faults);
    let text = crate::output::Render::human(&shown);
    for line in [
        format!("unit {unit} \"Repair parser\": 20% is left, under the 50%"),
        String::from("no unit here: 20% is left, under the 50%"),
        String::from("nothing to take: 2 passed over for their pause level"),
    ] {
        assert!(text.contains(&line), "{line}: {text}");
    }
}

#[test]
fn work_passed_over_for_its_level_counts_as_held_by_the_queue_and_hides_no_short_one() {
    let db = Db::new();
    let mut store = db.store();
    add(&mut store, "Repair parser", &[], 0);
    let parked_low = add(&mut store, "Sweep the attic", &[], 0);
    let mut seen = super::QueueSeen {
        lists_all_work: true,
        ..Default::default()
    };
    let why = Some(String::from("20% is left, under the 50%"));
    seen.held_by_level.units.insert(parked_low, why);
    let mut short_for = |lanes: u32| {
        up_with_lanes(&mut store, lanes, 0);
        let mut shown = running_lanes(&mut store, 5000);
        shown.with_queue(super::queue(&mut store, at(5000), &seen).unwrap());
        dry(&shown).map(|fault| fault.reason.clone())
    };
    assert_eq!(short_for(2), None, "the two would fill the lanes");
    assert_eq!(
        short_for(5).as_deref(),
        Some(
            "The queue holds 1 takeable unit or issue and 1 passed over for their pause level for 5 running lanes: approve or add work, or run fewer lanes."
        )
    );
}

#[test]
fn a_unit_ready_to_land_that_its_level_holds_is_shown_with_why() {
    let db = Db::new();
    let mut store = db.store();
    let (held, _) = ready_to_land(&mut store, "Sweep the attic", None, 1);
    let (free, _) = ready_to_land(&mut store, "Repair parser", None, 2);
    let why = "20% is left, under the 50%";
    let mut seen = super::QueueSeen::default();
    seen.held_by_level.units.insert(held, Some(why.to_owned()));
    let queue = super::queue(&mut store, at(9), &seen).unwrap();
    let mut text = String::new();
    queue.human(&mut text);
    assert_eq!(
        text,
        format!(
            "  waits to land, passed over for its pause level: unit {held} \"Sweep the attic\": {why}\n"
        ),
        "unit {free} is not held"
    );
    let json = serde_json::to_value(&queue).unwrap();
    assert_eq!(
        json["to_land_under_their_level"],
        json!([{"unit": held, "key": null, "title": "Sweep the attic", "why": why}])
    );
}

#[test]
fn idle_with_work_needs_ten_quiet_minutes_and_one_unexplained_lane() {
    let db = Db::new();
    let mut store = db.store();
    let unit = add(&mut store, "Repair parser", &[], 0);
    Runs::new(&mut store)
        .up(
            &Up {
                lanes: Some(2),
                ..Up::default()
            },
            at(1),
        )
        .unwrap();
    assert!(running_lanes(&mut store, 301).faults.is_empty());
    let mut shown = running_lanes(&mut store, 661);
    assert_eq!(shown.lanes.len(), 2);
    assert_eq!(shown.faults.len(), 1);
    let fault = &shown.faults[0];
    assert_eq!(fault.key, "idle_with_work");
    assert_eq!(fault.since, at(1));
    assert!(
        fault
            .reason
            .contains(&format!("\"Repair parser\" (unit {unit})"))
    );
    assert!(crate::output::Render::human(&shown).contains(&format!(
        "{} since {}: {}",
        fault.key, fault.since, fault.reason
    )));
    assert_eq!(shown.faults, running_lanes(&mut store, 700).faults);
    let listed = super::QueueSeen {
        listed: vec![listed_issues(&[42], 660)],
        ..Default::default()
    };
    let mut queue = super::queue(&mut store, at(661), &listed).unwrap();
    queue.takeable.clear();
    shown.with_queue(queue);
    assert!(shown.faults[0].reason.contains("github:o/r#42"));
    shown.run.as_mut().unwrap().until = Some(at(661));
    shown.with_queue(shown.queue.clone());
    assert!(shown.faults.is_empty());

    LaneWaits::new(&mut store)
        .paused_for_usage("lane-1", at(890), "limit", || at(701))
        .unwrap();
    assert!(running_lanes(&mut store, 702).faults.is_empty());
    let mut waking = running_lanes(&mut store, 891);
    assert!(
        waking.faults.is_empty(),
        "keep excluding an open usage wait until the running lane ends it"
    );
    waking
        .lanes
        .iter_mut()
        .find(|lane| lane.lane == "lane-1")
        .unwrap()
        .running = false;
    waking.with_queue(waking.queue.clone());
    assert_eq!(
        waking.faults[0].key, "idle_with_work",
        "ignore an expired wait left by a stopped lane"
    );
    LaneWaits::new(&mut store)
        .end("lane-1", tracker::WaitsOn::Usage, || at(900))
        .unwrap();
    assert!(running_lanes(&mut store, 1499).faults.is_empty());
    assert_eq!(running_lanes(&mut store, 1500).faults[0].since, at(900));
    Tracker::new(&mut store)
        .park(unit, "later", at(1501))
        .unwrap();
    Tracker::new(&mut store)
        .unpark(unit, "ready", at(1502))
        .unwrap();
    Tracker::new(&mut store)
        .note(unit, "a note does not end the quiet", at(1600))
        .unwrap();
    assert!(running_lanes(&mut store, 2101).faults.is_empty());
    assert_eq!(running_lanes(&mut store, 2102).faults[0].since, at(1502));
}

#[test]
fn only_held_and_waiting_units_leave_idle_lanes_without_a_fault() {
    let db = Db::new();
    let mut store = db.store();
    let held = issue_unit(&mut store, 1, &[], 0);
    issue_unit(&mut store, 2, &[On::Unit(held)], 1);
    up(&mut store, 2);
    let mut shown = running_lanes(&mut store, 700);
    let seen = super::QueueSeen {
        held: vec![super::queue::HeldSeen {
            key: "github:o/r#1".into(),
            pull_request: Some(3),
            url: None,
            head: None,
            permission_unknown: None,
            why: None,
            by: "lane-1".into(),
            at: at(699),
        }],
        ..Default::default()
    };
    shown.with_queue(super::queue(&mut store, at(700), &seen).unwrap());
    assert_eq!(shown.queue.queued.held_elsewhere, 1);
    assert_eq!(shown.queue.queued.waiting, 1);
    assert!(
        shown.faults.is_empty(),
        "only takeable units or new issues explain idle work"
    );
}

fn holds_since(store: &Store, second: i64, numbers: &[u64]) {
    let waits: Vec<String> = numbers
        .iter()
        .map(|number| format!("o/r#{number} waits on a mended main"))
        .collect();
    let hold = crate::issue_needs::FactoryHold {
        cause: String::from("main fails"),
        since: at(second),
        issues: numbers
            .iter()
            .map(|number| {
                (
                    lane::issue_key("o/r", *number),
                    String::from("a mended main"),
                )
            })
            .collect(),
    };
    for (name, kept) in [
        (crate::issue_needs::ISSUE_WAITS, json!(waits)),
        (crate::issue_needs::FACTORY_HOLDS, json!([hold])),
    ] {
        std::fs::write(store.state_dir().join(name), kept.to_string()).unwrap();
    }
}

fn factory_hold(shown: &super::Status) -> Option<&super::Fault> {
    shown
        .faults
        .iter()
        .find(|fault| fault.key == "factory_hold")
}

#[test]
fn a_factorys_hold_that_leaves_a_lane_idle_for_ten_minutes_is_a_fault_until_it_lets_go() {
    let db = Db::new();
    let mut store = db.store();
    let queued = issue_unit(&mut store, 1, &[], 0);
    up_with_lanes(&mut store, 2, 0);
    holds_since(&store, 100, &[1, 7]);
    let shown = with_all_work_listed(&mut store, &[1, 7], 699);
    assert_eq!(factory_hold(&shown), None);
    let shown = with_all_work_listed(&mut store, &[1, 7], 700);
    let fault = factory_hold(&shown).unwrap();
    assert_eq!(fault.since, at(100));
    for said in [
        "\"#1 task\" (github:o/r#1) and 1 other issue",
        "waits on a mended main",
        "ends once the factory no longer gives that reason",
    ] {
        assert!(fault.reason.contains(said), "{}", fault.reason);
    }

    Tracker::new(&mut store)
        .need(queued, &On::Time(at(9000)), at(701))
        .unwrap();
    let shown = with_all_work_listed(&mut store, &[1, 7], 702);
    let fault = factory_hold(&shown).unwrap();
    assert!(
        fault
            .reason
            .contains("\"task 7\" (github:o/r#7). The first"),
        "a unit with another need does not wait on the hold alone, and a fresh move ends no hold: {}",
        fault.reason
    );

    let mut busy = with_all_work_listed(&mut store, &[1, 7], 702);
    for lane in &mut busy.lanes {
        lane.unit = Some(queued.0);
    }
    busy.with_queue(busy.queue.clone());
    assert_eq!(factory_hold(&busy), None, "no lane is idle");

    let mut unread = running_lanes(&mut store, 702);
    let seen = issues_not_read(vec![listed_issues(&[1, 7], 600)]);
    unread.with_queue(super::queue(&mut store, at(702), &seen).unwrap());
    assert_eq!(factory_hold(&unread), None);
    assert!(
        unread
            .faults_not_judged
            .contains(&String::from("factory_hold"))
    );

    std::fs::remove_file(store.state_dir().join(crate::issue_needs::FACTORY_HOLDS)).unwrap();
    let shown = with_all_work_listed(&mut store, &[1, 7], 703);
    assert_eq!(factory_hold(&shown), None, "a blocker's hold is no fault");
}

#[test]
fn a_factorys_hold_that_leaves_work_the_run_can_take_is_no_fault() {
    let db = Db::new();
    let mut store = db.store();
    up_with_lanes(&mut store, 2, 0);
    holds_since(&store, 0, &[7]);
    let shown = with_all_work_listed(&mut store, &[7, 8], 5000);
    assert_eq!(factory_hold(&shown), None, "issue 8 is left");

    let mut shown = with_all_work_listed(&mut store, &[7], 5000);
    assert!(factory_hold(&shown).is_some());
    shown.run.as_mut().unwrap().only = vec![String::from("docs")];
    shown.with_queue(shown.queue.clone());
    assert_eq!(factory_hold(&shown), None, "the run never takes issue 7");

    add(&mut store, "Repair parser", &[], 1);
    let shown = with_all_work_listed(&mut store, &[7], 5000);
    assert_eq!(factory_hold(&shown), None, "a queued unit is left");
}

#[test]
fn status_says_until_when_the_lanes_wait_out_an_outage_and_calls_a_long_one_a_fault() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("github.json");
    let db = Db::new();
    let mut store = db.store();
    let mut calls = lane::GithubCalls::default();
    let mut fails = |second| {
        calls
            .refused(
                &lane::Backoff::default(),
                "HTTP 502: Bad Gateway",
                at(second),
                || None,
            )
            .unwrap();
        std::fs::write(
            lane::outage_file(&file),
            serde_json::to_string(&calls).unwrap(),
        )
        .unwrap();
    };
    fails(0);
    fails(60);
    let mut shown = running_lanes(&mut store, 90);
    shown.with_github(Some(&file));
    assert!(shown.github.is_none());
    let outage = shown.github_outage.as_ref().unwrap();
    assert_eq!((outage.until, outage.refusals), (at(180), 2));
    let text = crate::output::Render::human(&shown);
    let said = text.lines().next().unwrap();
    assert!(
        said.starts_with("GitHub could not be reached or answered with a server error at ")
            && said.contains("(HTTP 502: Bad Gateway)")
            && said.contains("no lander of wf's own queue lands until ")
            && said.contains("2 failures in a row"),
        "{text}"
    );
    assert!(shown.faults.is_empty());
    for second in (180..=3600).step_by(480) {
        fails(second);
    }
    let mut later = running_lanes(&mut store, 3600);
    later.with_github(Some(&file));
    assert_eq!(later.faults[0].key, "github_outage");
    assert_eq!(later.faults[0].since, at(0));
}

#[test]
fn room_and_github_faults_start_at_the_first_wait_and_refusal() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let unit = add(&mut store, "Build", &[], 1);
    LaneWaits::new(&mut store)
        .waits_for_room(
            "lane-1",
            &RoomWait {
                unit,
                attempt: 1,
                memory: None,
                slots: vec!["heavy".into()],
                why: "busy".into(),
            },
            || at(10),
        )
        .unwrap();
    assert!(running_lanes(&mut store, 609).faults.is_empty());
    let shown = running_lanes(&mut store, 610);
    assert_eq!(shown.faults.len(), 1);
    assert_eq!(shown.faults[0].key, "room:lane-1");
    assert_eq!(shown.faults[0].since, at(10));
    LaneWaits::new(&mut store)
        .end_all("lane-1", || at(611))
        .unwrap();
    LaneWaits::new(&mut store)
        .waits_for_build(
            "lane-1",
            &BuildWait {
                unit,
                attempt: 1,
                why: "building".into(),
            },
            || at(612),
        )
        .unwrap();
    assert!(running_lanes(&mut store, 1300).faults.is_empty());
    LaneWaits::new(&mut store)
        .end_all("lane-1", || at(1301))
        .unwrap();
    let file = store.state_dir().join("github.json");
    let mut calls = lane::GithubCalls::default();
    for second in [0, 3500] {
        calls
            .refused(&lane::Backoff::default(), "limit", at(second), || {
                Some(at(second + 3500))
            })
            .unwrap();
    }
    std::fs::write(&file, serde_json::to_string(&calls).unwrap()).unwrap();
    let mut show = |second| {
        let mut shown = running_lanes(&mut store, second);
        shown.with_github(Some(&file));
        shown.with_queue(shown.queue.clone());
        shown.faults
    };
    assert!(show(3599).is_empty());
    let faults = show(3600);
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].key, "github");
    assert_eq!(faults[0].since, at(0));
    assert_eq!(
        show(7001),
        faults,
        "keep the GitHub fault between retries and exclude idle work"
    );
    assert_eq!(
        show(7601)[0].key,
        "idle_with_work",
        "forget an abandoned refusal"
    );
    assert!(calls.answered(at(7001)).unwrap());
    std::fs::write(&file, serde_json::to_string(&calls).unwrap()).unwrap();
    assert_eq!(
        show(7002)[0].key,
        "idle_with_work",
        "an answer ends the refusal immediately"
    );
}

#[test]
fn low_disk_keeps_its_first_observation_until_recovery_independently_of_a_lane_left_down() {
    let db = Db::new();
    let mut store = db.store();
    let run = up(&mut store, 0);
    Runs::new(&mut store)
        .leave_down(run.id, 1, "failed", || at(1))
        .unwrap();
    let os = test_services::Scripted::new();
    let mut look = |second, disk| {
        os.set_disk(disk);
        let (layer, _guard) = logdb::open(
            &crate::logging::log_path(store.state_dir()),
            "status".into(),
            |error| panic!("{error}"),
        )
        .unwrap();
        test_log::captured_by(layer, || {
            status(&mut store, &os, at(second), None, &NO_SCOPES, None).unwrap()
        })
    };
    let mut show = |second, free| look(second, Ok(os::Disk { free, total: 100 })).faults;
    let faults = show(2, 1);
    assert_eq!(faults.len(), 2);
    assert_eq!(faults[0].key, "low_disk");
    assert_eq!(faults[0].since, at(2));
    assert_eq!(faults[1].key, "left_down:lane-1");
    assert_eq!(faults[1].since, at(1));
    assert_eq!(show(3, 2), faults);
    assert_eq!(show(4, 50), faults[1..]);
    assert_eq!(show(5, 1)[0].since, at(5));
    for second in [6, 7] {
        let unread = look(second, Err(String::from("the disk gave no answer")));
        assert_eq!(unread.faults, faults[1..]);
        assert_eq!(unread.faults_not_judged, ["low_disk"]);
    }
    let low_again = look(
        8,
        Ok(os::Disk {
            free: 1,
            total: 100,
        }),
    );
    assert_eq!(low_again.faults[0].key, "low_disk");
    assert_eq!(
        low_again.faults[0].since,
        at(5),
        "a disk that was not read keeps since when it was low"
    );
    assert!(low_again.faults_not_judged.is_empty());
}

const HOUR: i64 = 3600;

fn start_member(
    store: &mut Store,
    os: &test_services::Scripted,
    run: tracker::RunId,
    (seat, start): (u32, u32),
    second: i64,
) -> os::JobName {
    let output = tempfile::tempdir().unwrap();
    let mut request = job_request("toy lane", "/work", output.path());
    request.tag = Some(lane::MemberTag { run, seat, start }.to_string());
    let job = jobs::Jobs::new(store, os)
        .launch(&request, "keeper", at(second))
        .unwrap();
    os.set(
        &job.name,
        os::Observed::Running {
            pid: 1,
            memory_in_use: None,
        },
    );
    job.name
}

fn asked_to_stay_awake(
    db: &Db,
    job: &os::JobName,
    asked: &std::io::Result<os::Awake>,
    second: i64,
) {
    let log = crate::logging::log_path(db.path.parent().unwrap());
    let (layer, guard) = logdb::open(&log, job.to_string(), |error| panic!("{error}")).unwrap();
    test_log::captured_by(layer, || {
        crate::awake::log_asked(asked, "it is working", Some(job));
    });
    drop(guard);
    let logged = rusqlite::Connection::open(&log)
        .unwrap()
        .execute(
            "UPDATE event SET at = ?1 WHERE invocation = ?2",
            rusqlite::params![at(second).as_microsecond(), job.as_str()],
        )
        .unwrap();
    assert_eq!(logged, 1);
}

fn status_with_sleep(
    db: &Db,
    store: &mut Store,
    os: &test_services::Scripted,
    masked: bool,
) -> super::Status {
    let mut shown = status(store, os, at(HOUR + 1), None, &NO_SCOPES, None).unwrap();
    shown.may_sleep =
        crate::awake::may_sleep(db.path.parent().unwrap(), shown.members(), || masked).unwrap();
    shown
}

#[test]
fn status_names_each_running_member_whose_latest_start_could_not_keep_the_machine_awake() {
    let refused = || Err(std::io::Error::other("the login manager refused"));
    let db = Db::new();
    let mut store = db.store();
    let os = test_services::Scripted::new();
    let run = up(&mut store, 0).id;
    let lane = start_member(&mut store, &os, run, (1, 1), 0);
    let lander = start_member(&mut store, &os, run, (tracker::LANDER_SEAT, 1), 0);
    assert_eq!(
        status_with_sleep(&db, &mut store, &os, false).may_sleep,
        [],
        "no log yet"
    );

    asked_to_stay_awake(&db, &lander, &Ok(os::Awake::CannotSleep), 1);
    assert_eq!(
        status_with_sleep(&db, &mut store, &os, false).may_sleep,
        [],
        "a machine that cannot sleep needs no inhibitor"
    );

    asked_to_stay_awake(&db, &lane, &refused(), 1);
    let shown = status_with_sleep(&db, &mut store, &os, false);
    assert_eq!(shown.may_sleep.len(), 1, "{:?}", shown.may_sleep);
    assert_eq!(shown.may_sleep[0].lane, "lane-1");
    assert_eq!(shown.may_sleep[0].why, "the login manager refused");
    let text = crate::output::Render::human(&shown);
    assert!(
        text.contains("the machine may sleep under lane-1, which could not keep it awake: the login manager refused\n")
            && text.contains("log in at the desktop")
            && text.contains("systemctl mask sleep.target"),
        "{text}"
    );
    assert_eq!(
        status_with_sleep(&db, &mut store, &os, true).may_sleep,
        [],
        "masking the sleep target fixes it without a new start"
    );

    os.set(
        &lane,
        os::Observed::Ended(os::End {
            how: os::How::Exited { code: 1 },
            ended_at: Some(at(HOUR)),
            memory_peak: None,
            cpu_ns: None,
            timed_out: false,
            asleep: None,
        }),
    );
    assert_eq!(
        status_with_sleep(&db, &mut store, &os, false).may_sleep,
        [],
        "a lane that ended is not at work"
    );
    start_member(&mut store, &os, run, (1, 2), HOUR);
    let shown = status_with_sleep(&db, &mut store, &os, false);
    assert!(shown.lanes[0].running);
    assert_eq!(
        shown.may_sleep,
        [],
        "the start the refusal came from was replaced"
    );

    let lander = start_member(&mut store, &os, run, (tracker::LANDER_SEAT, 2), HOUR);
    asked_to_stay_awake(&db, &lander, &refused(), HOUR);
    assert_eq!(
        status_with_sleep(&db, &mut store, &os, false).may_sleep[0].lane,
        "lander"
    );
}

fn begin_step(store: &Store, (unit, attempt): (UnitId, u32), kind: &str, input: &str, second: i64) {
    store
        .sql()
        .unwrap()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             SELECT ?1, ?2, count(*), ?3, ?4, ?5 FROM effect WHERE unit = ?1 AND attempt = ?2",
            rusqlite::params![unit.0, attempt, kind, input, at(second).as_millisecond()],
        )
        .unwrap();
}

fn end_step(store: &Store, (unit, attempt): (UnitId, u32), result: &str, second: i64) {
    store
        .sql()
        .unwrap()
        .execute(
            "UPDATE effect SET result = ?3, ended_at = ?4 WHERE unit = ?1 AND attempt = ?2 AND result IS NULL",
            rusqlite::params![unit.0, attempt, result, at(second).as_millisecond()],
        )
        .unwrap();
}

fn step(store: &Store, claimed: (UnitId, u32), kind: &str, result: &str, second: i64) {
    begin_step(store, claimed, kind, "{}", second);
    end_step(store, claimed, result, second);
}

fn claimed(store: &mut Store, title: &str, second: i64) -> (UnitId, u32) {
    let id = add(store, title, &[], second);
    let claimed = claim(store, second);
    assert_eq!(claimed.unit.id, id);
    (id, claimed.attempt)
}

fn wait_for_the_merge(store: &mut Store, claimed: (UnitId, u32), probe: &str, second: i64) {
    wait_for_the_merge_of("abc", store, claimed, probe, second);
}

fn wait_for_the_merge_of(
    head: &str,
    store: &mut Store,
    claimed: (UnitId, u32),
    probe: &str,
    second: i64,
) {
    let input = json!({
        "on": [{ "probe": { "name": probe, "arg": format!("7@{head}/t{}", claimed.0) } }],
        "wake_on_stalled": false,
    });
    begin_step(
        store,
        claimed,
        tracker::WAIT_STEP,
        &input.to_string(),
        second,
    );
    Tracker::new(store)
        .suspend(claimed.0, claimed.1, "waits", at(second))
        .unwrap();
}

fn asked_github(store: &Store, unit: UnitId, probe: &str, met: Option<&str>, second: i64) {
    asked_github_of("abc", store, unit, probe, met, second);
}

fn asked_github_of(
    head: &str,
    store: &Store,
    unit: UnitId,
    probe: &str,
    met: Option<&str>,
    second: i64,
) {
    store
        .sql()
        .unwrap()
        .execute(
            "INSERT INTO probe (name, arg, checked_at, met_at, detail) VALUES (?1, ?2, ?3, iif(?4 IS NULL, NULL, ?3), ?4)
             ON CONFLICT (name, arg) DO UPDATE SET checked_at = excluded.checked_at, met_at = excluded.met_at, detail = excluded.detail",
            rusqlite::params![probe, format!("7@{head}/t{unit}"), at(second).as_millisecond(), met],
        )
        .unwrap();
}

fn passes_and_waits(store: &mut Store, title: &str, probe: &str, second: i64) -> (UnitId, u32) {
    let claimed = claimed(store, title, second);
    step(
        store,
        claimed,
        tracker::PULL_REQUEST_STEP,
        r#"{"number":7}"#,
        second,
    );
    wait_for_the_merge(store, claimed, probe, second);
    claimed
}

fn not_landing(store: &mut Store, second: i64) -> Option<super::Fault> {
    running_lanes(store, second)
        .faults
        .into_iter()
        .find(|fault| fault.key.starts_with("finished_not_landing:"))
}

const LATE: i64 = 45 * 60;

#[test]
fn finished_work_is_late_45_minutes_after_its_first_pass_whatever_else_lands() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let probe = lane::STACK_LANDER_PR_PROBE;
    let (oldest, _) = passes_and_waits(&mut store, "Repair parser", probe, 10);
    let (second, _) = passes_and_waits(&mut store, "Update guide", probe, 20);
    asked_github(&store, oldest, probe, None, 10 + LATE - 1);
    land(&mut store, "land meanwhile", 10 + LATE - 1);
    assert_eq!(not_landing(&mut store, 10 + LATE - 1), None);
    assert_eq!(
        not_landing(&mut store, 10 + LATE),
        None,
        "GitHub was last asked before the bound, so it may have landed since"
    );
    asked_github(&store, oldest, probe, None, 10 + LATE);
    let fault = not_landing(&mut store, 10 + LATE).unwrap();
    assert_eq!(fault.since, at(10));
    assert_eq!(
        fault.reason,
        format!(
            "#7 \"Repair parser\" (unit {oldest}) has not landed 45 minutes after first passing the gate. It was never sent back. Other work has landed since."
        )
    );
    asked_github(&store, second, probe, None, 20 + LATE);
    let both: Vec<_> = running_lanes(&mut store, 20 + LATE)
        .faults
        .into_iter()
        .filter(|fault| fault.key.starts_with("finished_not_landing:"))
        .map(|fault| fault.since)
        .collect();
    assert_eq!(both, [at(10), at(20)], "each late pull request is listed");
    let merged = r#"{"pr":"merged","commit":"abc"}"#;
    asked_github(&store, oldest, probe, Some(merged), 21 + LATE);
    let left = not_landing(&mut store, 21 + LATE).unwrap();
    assert_eq!(left.since, at(20));
    assert!(left.reason.contains("Update guide"));
}

fn github_says(store: &mut Store, probe: &str, why: &str, second: i64) {
    let why = String::from(why);
    github_answers(store, probe, tracker::Probing::NotYet { why }, second);
}

fn github_answers(store: &mut Store, probe: &str, said: tracker::Probing, second: i64) {
    let says = tracker::Probe::new(probe, SignedDuration::ZERO, move |_| Ok(said.clone()));
    let ran = tracker::Probes::new(store).run_due(&[says], &|| at(second));
    assert_eq!(ran.unwrap().len(), 1);
}

fn no_check() -> tracker::Probing {
    tracker::Probing::NothingReported {
        why: String::from("GitHub names none"),
    }
}

const LANDS_BY_ITSELF: &str = "which lands only once one passes. To end this, add a CI workflow that runs on pull requests, or give the factory a last check that posts a commit status.";
const THE_STACK_LANDER_TAKES_IT: &str = "which the stack lander takes only once the gate's status passes. To end this, give the factory a last check that posts the status name given to the stack lander. A CI workflow alone is not enough.";

fn names_the_missing_check(second: i64, what_ends_it: &str) -> String {
    format!(
        "wf has asked GitHub since {}, and no check has reported on #7, {what_ends_it}",
        crate::up::local_time(at(second))
    )
}

const LOOK_AT_THE_LANDER: &str = "This factory has seen nothing else land since. Check that what lands them, the stack lander or else the lanes, runs and is not stuck.";

#[test]
fn a_late_pull_request_no_check_reports_on_names_the_missing_check_and_what_ends_it() {
    for (probe, what_ends_it) in [
        (lane::PR_PROBE, LANDS_BY_ITSELF),
        (lane::STACK_LANDER_PR_PROBE, THE_STACK_LANDER_TAKES_IT),
    ] {
        let db = Db::new();
        let mut store = db.store();
        up(&mut store, 0);
        let (unit, _) = passes_and_waits(&mut store, "Repair parser", probe, 10);
        github_answers(&mut store, probe, no_check(), 20);
        github_answers(&mut store, probe, no_check(), 9 + LATE);
        assert_eq!(not_landing(&mut store, 9 + LATE), None);

        github_answers(&mut store, probe, no_check(), 10 + LATE);
        let fault = not_landing(&mut store, 10 + LATE).unwrap();
        assert_eq!(fault.key, "finished_not_landing:7");
        assert_eq!(fault.since, at(10));
        assert_eq!(
            fault.reason,
            format!(
                "#7 \"Repair parser\" (unit {unit}) has not landed 45 minutes after first passing the gate. It was never sent back. This factory has seen nothing else land since. {}",
                names_the_missing_check(20, what_ends_it)
            )
        );

        land(&mut store, "land meanwhile", 11 + LATE);
        github_answers(&mut store, probe, no_check(), 11 + 2 * LATE);
        let shown = running_lanes(&mut store, 11 + 2 * LATE);
        assert_eq!(
            landing_keys(&shown),
            ["finished_not_landing:7", "landing_stopped"]
        );
        for key in landing_keys(&shown) {
            let reason = reason_of(&shown, key);
            assert!(
                reason.ends_with(&names_the_missing_check(20, what_ends_it)),
                "{reason}"
            );
        }

        github_says(&mut store, probe, "test still runs", 12 + 2 * LATE);
        github_answers(&mut store, probe, no_check(), 13 + 2 * LATE);
        let again = not_landing(&mut store, 13 + 2 * LATE).unwrap().reason;
        assert!(
            again.ends_with(&names_the_missing_check(13 + 2 * LATE, what_ends_it)),
            "the time counts from the last answer that named a check: {again}"
        );
    }
}

fn github_reports_a_check_on(store: &mut Store, checked: &[UnitId], second: i64) {
    let ends: Vec<String> = checked.iter().map(|unit| format!("/t{unit}")).collect();
    let says = tracker::Probe::new(lane::PR_PROBE, SignedDuration::ZERO, move |arg| {
        Ok(match ends.iter().any(|end| arg.ends_with(end)) {
            true => tracker::Probing::NotYet {
                why: String::from("its checks passed"),
            },
            false => no_check(),
        })
    });
    let ran = tracker::Probes::new(store).run_due(&[says], &|| at(second));
    assert_eq!(ran.unwrap().len(), 2);
}

#[test]
fn landing_stopped_points_at_the_lander_while_a_late_pull_request_has_a_check() {
    for (landed, checked_first) in [(30, false), (30, true), (15, true)] {
        let db = Db::new();
        let mut store = db.store();
        up(&mut store, 0);
        let (first, _) = passes_and_waits(&mut store, "Repair parser", lane::PR_PROBE, 10);
        if landed < 20 {
            land(&mut store, "land meanwhile", landed);
        }
        let (second, _) = passes_and_waits(&mut store, "Update guide", lane::PR_PROBE, 20);
        if landed > 20 {
            land(&mut store, "land meanwhile", landed);
        }
        let (checked, title) = match checked_first {
            true => (first, "Repair parser"),
            false => (second, "Update guide"),
        };
        github_reports_a_check_on(&mut store, &[checked], 30 + LATE);
        let shown = running_lanes(&mut store, 30 + LATE);
        let reason = reason_of(&shown, "landing_stopped");
        assert!(
            reason.contains(title) && reason.ends_with("runs and is not stuck."),
            "landed at {landed}: {reason}"
        );

        github_reports_a_check_on(&mut store, &[], 31 + LATE);
        let shown = running_lanes(&mut store, 31 + LATE);
        let reason = reason_of(&shown, "landing_stopped");
        assert!(
            reason.contains("Repair parser") && reason.ends_with(LANDS_BY_ITSELF),
            "landed at {landed}: {reason}"
        );
    }
}

#[test]
fn a_late_pull_request_a_check_reported_on_still_points_at_the_lander() {
    let probe = lane::PR_PROBE;
    for why in [
        "checks on pull request #7 have not passed yet: test",
        "GitHub has not said pull request #7 merges cleanly yet",
        "no check has reported on pull request #7",
    ] {
        let db = Db::new();
        let mut store = db.store();
        up(&mut store, 0);
        passes_and_waits(&mut store, "Repair parser", probe, 10);
        github_answers(&mut store, probe, no_check(), 20);
        github_says(&mut store, probe, why, 10 + LATE);
        let reason = not_landing(&mut store, 10 + LATE).unwrap().reason;
        assert!(reason.ends_with(LOOK_AT_THE_LANDER), "{reason}");
    }

    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    passes_and_waits(&mut store, "Repair parser", probe, 10);
    github_answers(&mut store, probe, no_check(), 20);
    let detail = String::from(r#"{"pr":"checks_passed"}"#);
    github_answers(&mut store, probe, tracker::Probing::Met { detail }, 30);
    let reason = not_landing(&mut store, 10 + LATE).unwrap().reason;
    assert!(reason.ends_with(LOOK_AT_THE_LANDER), "{reason}");
}

#[test]
fn a_reviewed_pull_request_is_late_45_minutes_after_its_wait_for_the_review_ended() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let probe = lane::STACK_LANDER_PR_PROBE;
    let (unit, _) = passes_and_waits(&mut store, "Repair parser", probe, 10);
    let awaits = "pull request #7 waits for an approving review by ada";
    github_says(&mut store, probe, awaits, 20);
    github_says(&mut store, probe, awaits, 2 * LATE);
    let waits = running_lanes(&mut store, 2 * LATE);
    assert_eq!(landing_keys(&waits), Vec::<&str>::new());
    assert_eq!(waits.faults_not_over, Vec::<String>::new());

    let approved = 2 * LATE + 60;
    let lands_next = "pull request #7 waits for the stack lander to land it";
    for early in [approved, approved + LATE - 1] {
        github_says(&mut store, probe, lands_next, early);
        let shown = running_lanes(&mut store, early);
        assert_eq!(landing_keys(&shown), Vec::<&str>::new());
        assert_eq!(shown.faults_not_over, Vec::<String>::new());
    }
    github_says(&mut store, probe, lands_next, approved + LATE);
    let late = not_landing(&mut store, approved + LATE).unwrap();
    assert_eq!(late.since, at(approved));
    assert!(
        late.reason.starts_with(&format!(
            "#7 \"Repair parser\" (unit {unit}) has not landed 45 minutes after its wait for a review ended. "
        )),
        "{}",
        late.reason
    );
}

fn passes(store: &mut Store, title: &str, number: u32, second: i64) -> (UnitId, u32) {
    let claimed = claimed(store, title, second);
    let opened = json!({ "number": number }).to_string();
    step(store, claimed, tracker::PULL_REQUEST_STEP, &opened, second);
    claimed
}

fn sent_back_for_a_conflict(store: &Store, held: (UnitId, u32), number: u32, second: i64) {
    let head = format!("head-{second}");
    let input = json!({ "number": number, "head": head, "merge_base_branch": true });
    let result = json!({ "head": head, "conflicted": ["src/parser.rs"] });
    begin_step(
        store,
        held,
        tracker::PULL_REQUEST_SYNC_STEP,
        &input.to_string(),
        second,
    );
    end_step(store, held, &result.to_string(), second);
}

fn landing_keys(shown: &super::Status) -> Vec<&str> {
    let keys = shown.faults.iter().map(|fault| fault.key.as_str());
    keys.filter(|key| key.contains("landing")).collect()
}

fn reason_of<'a>(shown: &'a super::Status, key: &str) -> &'a str {
    let fault = shown.faults.iter().find(|fault| fault.key == key);
    &fault.unwrap().reason
}

const PUSH: &str = lane::PULL_REQUEST_PUSH_STEP;

#[test]
fn a_late_pull_request_that_goes_round_keeps_its_own_key_and_names_its_conflicts() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let round = passes(&mut store, "Repair parser", 7, 10);
    land(&mut store, "land meanwhile", 100);
    sent_back_for_a_conflict(&store, round, 7, 200);
    step(&store, round, PUSH, "{}", 300);
    sent_back_for_a_conflict(&store, round, 7, LATE - 100);
    let early = running_lanes(&mut store, LATE - 50);
    assert_eq!(early.faults_not_over, Vec::<String>::new(), "not late yet");
    step(&store, round, PUSH, "{}", LATE);

    let late = running_lanes(&mut store, 10 + LATE);
    assert_eq!(landing_keys(&late), ["finished_not_landing:7"]);
    assert_eq!(
        reason_of(&late, "finished_not_landing:7"),
        format!(
            "#7 \"Repair parser\" (unit {}) has not landed 45 minutes after first passing the gate. It was sent back 2 times, each for a conflict, the last for a conflict with the base branch in src/parser.rs. Other work has landed since.",
            round.0
        )
    );
    assert_eq!(late.faults_not_over, Vec::<String>::new());

    sent_back_for_a_conflict(&store, round, 7, 20 + LATE);
    let repaired = running_lanes(&mut store, 30 + LATE);
    assert_eq!(landing_keys(&repaired), Vec::<&str>::new());
    assert_eq!(repaired.faults_not_over, ["finished_not_landing:7"]);
    step(&store, round, PUSH, "{}", 40 + LATE);
    let again = running_lanes(&mut store, 50 + LATE);
    assert_eq!(landing_keys(&again), ["finished_not_landing:7"]);
    assert!(reason_of(&again, "finished_not_landing:7").contains("sent back 3 times"));

    passes(&mut store, "Update guide", 8, 60 + LATE);
    let second = running_lanes(&mut store, 60 + 2 * LATE);
    assert!(
        landing_keys(&second).contains(&"finished_not_landing:8"),
        "a second late pull request has a key of its own: {:?}",
        second.faults
    );

    Tracker::new(&mut store)
        .release(round.0, round.1, "again", at(70 + 2 * LATE))
        .unwrap();
    let queued = running_lanes(&mut store, 71 + 2 * LATE);
    assert!(
        queued
            .faults_not_over
            .contains(&String::from("finished_not_landing:7"))
    );
    Tracker::new(&mut store)
        .drop_unit(round.0, "not wanted", at(72 + 2 * LATE))
        .unwrap();
    let dropped = running_lanes(&mut store, 73 + 2 * LATE);
    assert!(
        !dropped
            .faults_not_over
            .contains(&String::from("finished_not_landing:7")),
        "its unit ended, so the fault is over"
    );
}

#[test]
fn a_pull_request_sent_back_while_nothing_landed_points_at_the_lander() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    land(&mut store, "land before", 5);
    let round = passes(&mut store, "Repair parser", 7, 10);
    sent_back_for_a_conflict(&store, round, 7, 200);
    step(&store, round, PUSH, "{}", LATE);
    let late = running_lanes(&mut store, 10 + LATE);
    assert_eq!(landing_keys(&late), ["finished_not_landing:7"]);
    let reason = reason_of(&late, "finished_not_landing:7");
    assert!(
        reason.ends_with("It was sent back once, for a conflict with the base branch in src/parser.rs. This factory has seen nothing else land since. Check that what lands them, the stack lander or else the lanes, runs and is not stuck."),
        "{reason}"
    );
}

#[test]
fn landing_that_stops_after_others_landed_is_a_fault_of_its_own_until_one_lands() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let round = passes(&mut store, "Repair parser", 7, 10);
    land(&mut store, "land meanwhile", 100);
    sent_back_for_a_conflict(&store, round, 7, 200);
    step(&store, round, PUSH, "{}", LATE);
    let waits = running_lanes(&mut store, 2 * LATE - 1);
    assert_eq!(
        landing_keys(&waits),
        ["finished_not_landing:7"],
        "it has not waited 45 minutes since its last repair"
    );
    let stopped = running_lanes(&mut store, 2 * LATE);
    assert_eq!(
        landing_keys(&stopped),
        ["finished_not_landing:7", "landing_stopped"]
    );
    assert!(!reason_of(&stopped, "finished_not_landing:7").contains("lander"));
    assert!(reason_of(&stopped, "landing_stopped").contains("Check that what lands them"));

    sent_back_for_a_conflict(&store, round, 7, 10 + 2 * LATE);
    step(&store, round, PUSH, "{}", 20 + 2 * LATE);
    let again = running_lanes(&mut store, 30 + 2 * LATE);
    assert_eq!(landing_keys(&again), ["finished_not_landing:7"]);
    assert_eq!(
        again.faults_not_over,
        ["landing_stopped"],
        "nothing has landed, so going round once more is not a new stop"
    );
    land(&mut store, "land again", 40 + 2 * LATE);
    let landed = running_lanes(&mut store, 50 + 2 * LATE);
    assert_eq!(landing_keys(&landed), ["finished_not_landing:7"]);
    assert_eq!(landed.faults_not_over, Vec::<String>::new());
}

#[test]
fn a_recheck_and_a_new_attempt_on_the_same_pull_request_keep_its_first_pass() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let first = claimed(&mut store, "Repair parser", 10);
    let opened = r#"{"number":7}"#;
    step(&store, first, tracker::PULL_REQUEST_STEP, opened, 10);
    step(&store, first, lane::BASE_SYNC_STEP, "{}", 1000);
    step(&store, first, lane::PULL_REQUEST_PUSH_STEP, "{}", 1001);
    begin_step(&store, first, "check", "{}", LATE);
    assert_eq!(not_landing(&mut store, 10 + LATE).unwrap().since, at(10));
    Tracker::new(&mut store)
        .release(first.0, first.1, "again", at(11 + LATE))
        .unwrap();
    assert_eq!(not_landing(&mut store, 12 + LATE), None);
    let again = (first.0, claim(&mut store, 13 + LATE).attempt);
    assert_eq!(
        not_landing(&mut store, 14 + LATE),
        None,
        "the new attempt has not finished yet"
    );
    step(&store, again, tracker::PULL_REQUEST_STEP, opened, 15 + LATE);
    assert_eq!(not_landing(&mut store, 16 + LATE).unwrap().since, at(10));
    Tracker::new(&mut store)
        .release(again.0, again.1, "once more", at(17 + LATE))
        .unwrap();
    let other = (first.0, claim(&mut store, 18 + LATE).attempt);
    step(
        &store,
        other,
        tracker::PULL_REQUEST_STEP,
        r#"{"number":8}"#,
        19 + LATE,
    );
    assert_eq!(not_landing(&mut store, 20 + LATE), None);
}

#[test]
fn work_sent_back_and_work_waiting_on_the_owner_is_not_late() {
    for (probe, said, late) in [
        (lane::OWNER_PR_PROBE, None, false),
        (lane::PR_PROBE, None, true),
        (lane::PR_PROBE, Some(r#"{"pr":"checks_passed"}"#), true),
        (lane::PR_PROBE, Some(r#"{"pr":"moved","head":"d"}"#), true),
        (lane::PR_PROBE, Some(r#"{"pr":"conflicts"}"#), false),
        (
            lane::PR_PROBE,
            Some(r#"{"pr":"checks_failed","checks":[]}"#),
            false,
        ),
        (
            lane::PR_PROBE,
            Some(r#"{"pr":"changes_requested","reviews":[]}"#),
            false,
        ),
        (
            lane::PR_PROBE,
            Some(r#"{"pr":"closed","comment":""}"#),
            false,
        ),
    ] {
        let db = Db::new();
        let mut store = db.store();
        up(&mut store, 0);
        let (unit, _) = passes_and_waits(&mut store, "Repair parser", probe, 10);
        asked_github(&store, unit, probe, said, 10 + LATE);
        assert_eq!(
            not_landing(&mut store, 11 + LATE).is_some(),
            late,
            "{probe} {said:?}"
        );
    }
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let fixing = claimed(&mut store, "Repair parser", 10);
    step(
        &store,
        fixing,
        tracker::PULL_REQUEST_STEP,
        r#"{"number":7}"#,
        10,
    );
    step(&store, fixing, tracker::PULL_REQUEST_SYNC_STEP, "{}", 11);
    begin_step(&store, fixing, "session", "{}", 12);
    assert_eq!(not_landing(&mut store, 10 + LATE), None);
    end_step(&store, fixing, "{}", 11 + LATE);
    step(
        &store,
        fixing,
        lane::PULL_REQUEST_PUSH_STEP,
        "{}",
        12 + LATE,
    );
    assert!(not_landing(&mut store, 13 + LATE).is_some());
    Tracker::new(&mut store)
        .escalate(
            fixing.0,
            fixing.1,
            "the grammar is ambiguous",
            at(14 + LATE),
        )
        .unwrap();
    assert_eq!(not_landing(&mut store, 15 + LATE), None);
}

#[test]
fn finished_work_is_late_only_once_the_open_run_asked_about_it() {
    let db = Db::new();
    let mut store = db.store();
    let probe = lane::STACK_LANDER_PR_PROBE;
    let (unit, _) = passes_and_waits(&mut store, "Repair parser", probe, 0);
    asked_github(&store, unit, probe, None, LATE);
    assert_eq!(not_landing(&mut store, LATE), None, "no run is open");
    up(&mut store, 2 * LATE);
    assert_eq!(
        not_landing(&mut store, 2 * LATE + 1),
        None,
        "it may have landed while no lane ran"
    );
    asked_github(&store, unit, probe, None, 2 * LATE + 2);
    assert_eq!(not_landing(&mut store, 2 * LATE + 2).unwrap().since, at(0));
}

fn up_with_lanes(store: &mut Store, lanes: u32, second: i64) {
    Runs::new(store)
        .up(
            &Up {
                lanes: Some(lanes),
                ..Up::default()
            },
            at(second),
        )
        .unwrap();
}

fn with_all_work_listed(store: &mut Store, issues: &[u64], second: i64) -> super::Status {
    let mut shown = running_lanes(store, second);
    let seen = super::QueueSeen {
        lists_all_work: true,
        listed: vec![listed_issues(issues, second)],
        ..Default::default()
    };
    shown.with_queue(super::queue(store, at(second), &seen).unwrap());
    shown
}

fn dry(shown: &super::Status) -> Option<&super::Fault> {
    shown.faults.iter().find(|fault| fault.key == "queue_short")
}

#[test]
fn a_queue_with_less_work_than_running_lanes_is_a_fault_after_ten_minutes() {
    let db = Db::new();
    let mut store = db.store();
    for title in ["a", "b", "c", "d"] {
        add(&mut store, title, &[], 0);
    }
    up_with_lanes(&mut store, 3, 0);
    claim(&mut store, 100);
    assert_eq!(dry(&with_all_work_listed(&mut store, &[], 5000)), None);
    claim(&mut store, 5001);
    assert_eq!(dry(&with_all_work_listed(&mut store, &[], 5600)), None);
    let shown = with_all_work_listed(&mut store, &[], 5601);
    let fault = dry(&shown).unwrap();
    assert_eq!(fault.since, at(5001));
    assert_eq!(
        fault.reason,
        "The queue holds 2 takeable units and issues for 3 running lanes: approve or add work, or run fewer lanes."
    );
    claim(&mut store, 5602);
    let shown = with_all_work_listed(&mut store, &[], 5602);
    assert_eq!(dry(&shown).unwrap().since, at(5001));
    assert_eq!(
        dry(&with_all_work_listed(&mut store, &[41, 42], 5602)),
        None,
        "two listed issues have no unit yet"
    );
}

#[test]
fn an_idle_factory_with_nothing_to_take_does_not_look_healthy() {
    let db = Db::new();
    let mut store = db.store();
    up_with_lanes(&mut store, 2, 0);
    let shown = with_all_work_listed(&mut store, &[], 600);
    assert_eq!(dry(&shown).unwrap().since, at(0));
    let text = crate::output::Render::human(&shown);
    assert!(
        text.contains("work for the lanes: no takeable unit or issue for 2 running lanes\n"),
        "{text}"
    );
}

#[test]
fn a_queue_is_not_called_dry_when_no_lane_claims_or_its_work_is_not_all_known() {
    let db = Db::new();
    let mut store = db.store();
    up_with_lanes(&mut store, 2, 0);
    let dry_now = || with_all_work_listed(&mut db.store(), &[], 700);
    assert!(dry(&dry_now()).is_some());
    let silent = |change: &dyn Fn(&mut super::Status)| {
        let mut shown = dry_now();
        change(&mut shown);
        shown.with_queue(shown.queue.clone());
        assert_eq!(dry(&shown), None);
        assert!(!crate::output::Render::human(&shown).contains("work for the lanes"));
    };
    silent(&|shown| shown.run.as_mut().unwrap().until = Some(at(700)));
    silent(&|shown| shown.lanes.iter_mut().for_each(|lane| lane.running = false));
    silent(&|shown| shown.run = None);
    for seen in [super::QueueSeen::default(), issues_not_read(Vec::new())] {
        let queue = super::queue(&mut store, at(700), &seen).unwrap();
        silent(&|shown| shown.queue = queue.clone());
    }
}

fn issues_not_read(last_listed: Vec<super::Listed>) -> super::QueueSeen {
    super::QueueSeen {
        lists_all_work: true,
        from_earlier: !last_listed.is_empty(),
        listed: last_listed,
        unknown: vec![String::from("cannot list the open issues")],
        ..Default::default()
    }
}

#[test]
fn a_fault_that_needs_the_issues_is_named_as_not_judged_while_they_are_not_read() {
    let db = Db::new();
    let mut store = db.store();
    up_with_lanes(&mut store, 2, 0);
    let keys = |shown: &super::Status| -> Vec<String> {
        shown.faults.iter().map(|fault| fault.key.clone()).collect()
    };
    let read = with_all_work_listed(&mut store, &[41], 700);
    assert_eq!(keys(&read), ["idle_with_work", "queue_short"]);
    assert!(read.faults_not_judged.is_empty());
    assert!(
        serde_json::to_value(&read)
            .unwrap()
            .get("faults_not_judged")
            .is_none()
    );

    for last_listed in [Vec::new(), vec![listed_issues(&[41], 600)]] {
        let mut shown = running_lanes(&mut store, 700);
        let seen = issues_not_read(last_listed);
        shown.with_queue(super::queue(&mut store, at(700), &seen).unwrap());
        assert!(shown.faults.is_empty(), "{:?}", shown.faults);
        assert_eq!(shown.faults_not_judged, ["idle_with_work", "queue_short"]);
        let text = crate::output::Render::human(&shown);
        assert!(
            text.contains(
                "faults that may stand, since what shows them was not read: idle_with_work, queue_short\n"
            ),
            "{text}"
        );
        let judged_after = |change: &dyn Fn(&mut super::Status)| {
            let mut shown = running_lanes(&mut db.store(), 700);
            change(&mut shown);
            shown.with_queue(super::queue(&mut db.store(), at(700), &seen).unwrap());
            shown.faults_not_judged
        };
        let none: [&str; 0] = [];
        assert_eq!(judged_after(&|shown| shown.run = None), none);
        assert_eq!(
            judged_after(&|shown| shown.run.as_mut().unwrap().until = Some(at(700))),
            none
        );
        assert_eq!(
            judged_after(&|shown| shown.lanes.iter_mut().for_each(|lane| lane.running = false)),
            none
        );
    }

    add(&mut store, "Repair parser", &[], 700);
    let mut idle = running_lanes(&mut store, 1400);
    let queue = super::queue(&mut store, at(1400), &issues_not_read(Vec::new())).unwrap();
    idle.with_queue(queue);
    assert_eq!(keys(&idle), ["idle_with_work"]);
    assert_eq!(
        idle.faults_not_judged,
        ["queue_short"],
        "a fault that stands was judged"
    );
}

#[test]
fn a_run_limited_to_a_label_says_what_is_left_under_it_and_running_out_is_no_fault() {
    let db = Db::new();
    let mut store = db.store();
    let labelled = |store: &mut Store, title: &str, label: &str| {
        let unit = NewUnit {
            title,
            kind: "unit",
            labels: &[label.into()],
            ..NewUnit::default()
        };
        Tracker::new(store).add_unit(&unit, at(0)).unwrap()
    };
    for title in ["a", "b", "c"] {
        labelled(&mut store, title, "docs");
    }
    labelled(&mut store, "d", "wf");
    let up = Up {
        lanes: Some(2),
        only: Only::Labels(vec!["docs".into()]),
        ..Up::default()
    };
    Runs::new(&mut store).up(&up, at(1)).unwrap();
    let claim_docs = |second| {
        Tracker::new(&mut db.store())
            .with_labels(tracker::LabelFilter::only(["docs"]))
            .claim("lane-1", TTL, at(second))
            .unwrap()
            .unwrap()
    };
    claim_docs(100);
    claim_docs(5000);
    let short = with_all_work_listed(&mut store, &[41, 42], 5600);
    assert_eq!(
        dry(&short),
        None,
        "a run limited with --only is often there to empty those labels"
    );
    let text = crate::output::Render::human(&short);
    assert!(
        text.contains("work for the lanes: 1 takeable unit or issue under the labels this run takes (+docs) for 2 running lanes; at "),
        "{text}"
    );
    let everything = Up {
        only: Only::Every,
        ..Up::default()
    };
    Runs::new(&mut store).up(&everything, at(5601)).unwrap();
    claim_docs(5602);
    let unlimited = with_all_work_listed(&mut store, &[], 6300);
    assert!(
        dry(&unlimited).is_some(),
        "the same queue is short for a run that takes everything"
    );
}

#[test]
fn finished_work_is_late_with_a_word_on_whether_this_run_keeps_the_stack_lander() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let probe = lane::STACK_LANDER_PR_PROBE;
    let (unit, _) = passes_and_waits(&mut store, "Repair parser", probe, 10);
    asked_github(&store, unit, probe, None, 10 + LATE);
    let mut shown = running_lanes(&mut store, 10 + LATE);
    shown.no_stack_lander = true;
    shown.with_queue(shown.queue.clone());
    let says = |shown: &super::Status, words: &str| {
        let late = |fault: &&super::Fault| fault.key == "finished_not_landing:7";
        let fault = shown.faults.iter().find(late).unwrap();
        assert!(fault.reason.ends_with(words), "{}", fault.reason);
    };
    says(
        &shown,
        "This run keeps no stack lander: check that one runs on another machine or was started by hand, and is not stuck.",
    );
    let keeps = Up {
        stack_lander: Some(true),
        ..Up::default()
    };
    Runs::new(&mut store).up(&keeps, at(11)).unwrap();
    says(
        &running_lanes(&mut store, 10 + LATE),
        "This run keeps the stack lander that lands them: check that it is up and not stuck.",
    );
}

const MERGED: &str = r#"{"pr":"merged","commit":"abc123"}"#;

fn members_that_keep_running() -> test_services::Scripted {
    let os = test_services::Scripted::new();
    os.on_start(|_| {
        vec![os::Observed::Running {
            pid: 7,
            memory_in_use: None,
        }]
    });
    os
}

fn keeper_looks(db: &Db, os: &test_services::Scripted, second: i64) -> super::Status {
    let mut store = db.store();
    keeper_keeps(&mut store, db, os, None, second);
    status(&mut store, os, at(second), None, &NO_SCOPES, None).unwrap()
}

fn keeper_keeps(
    store: &mut Store,
    db: &Db,
    os: &test_services::Scripted,
    lands_on: Option<&lane::Repo>,
    second: i64,
) {
    let output = db.path.with_file_name("jobs");
    let build = os::Build::of(b"the build this test runs");
    let clock = VirtualClock::new(at(second));
    let launch = |_: lane::Member, _: &tracker::Run| job_request("member", "/", &output);
    let installed = |_: &Path| Ok(build.clone());
    let mut keeper = lane::Keeper::new(store, os, &clock, &launch, build.clone(), &installed);
    if let Some(base) = lands_on {
        keeper = keeper.landings_move(base.clone());
    }
    keeper.keep(&mut || Ok(())).unwrap();
}

fn stalls_told(store: &Store, after: Cursor, second: i64) -> Vec<String> {
    read_news(store, after, at(second), &BTreeMap::new())
        .unwrap()
        .items
        .into_iter()
        .filter(|told| told.item.kind == NewsKind::LandingStalled)
        .map(|told| told.item.says)
        .collect()
}

#[test]
fn landing_that_stalls_with_no_stack_lander_here_wakes_a_wait_once_and_one_landing_clears_it() {
    let db = Db::new();
    let mut store = db.store();
    let os = members_that_keep_running();
    up(&mut store, 0);
    let probe = lane::STACK_LANDER_PR_PROBE;
    let first = passes_and_waits(&mut store, "Repair parser", probe, 10);
    let (second, _) = passes_and_waits(&mut store, "Update guide", probe, 20);
    let late = 10 + LATE;
    asked_github(&store, first.0, probe, None, late - 1);
    asked_github(&store, second, probe, None, late - 1);
    assert_eq!(keeper_looks(&db, &os, late - 1).landing_stalled, None);
    asked_github(&store, first.0, probe, None, late);
    assert_eq!(
        keeper_looks(&db, &os, late).landing_stalled,
        None,
        "the second may have landed since GitHub was last asked about it"
    );
    let before = Cursor::now(store.sql().unwrap(), Cursor::START, at(late)).unwrap();
    asked_github(&store, second, probe, None, late);

    let shown = keeper_looks(&db, &os, late);
    let stalled = shown.landing_stalled.clone().unwrap();
    assert_eq!(stalled.since, at(10));
    assert_eq!(
        stalled.says,
        format!(
            "after 45 minutes with none landed, 2 finished pull requests were waiting for a stack lander, the oldest #7 \"Repair parser\" (unit {}). This run keeps no stack lander: check that the machine whose run does is awake and on the network, and that its stack lander is up and not stuck.",
            first.0
        )
    );
    let line = format!(
        "  landing has stalled since {}: {}\n",
        super::clock_time(at(10)),
        stalled.says
    );
    let text = crate::output::Render::human(&shown);
    assert!(text.contains(&line), "{text}");

    let clock = VirtualClock::new(at(late));
    let woken = wait_for_news(&store, before, WAIT, &clock, &BTreeMap::new(), &|| {}).unwrap();
    assert!(woken.woke);
    assert_eq!(clock.now(), at(late), "it wakes at once");
    assert_eq!(stalls_told(&store, before, late), [stalled.says]);
    asked_github(&store, second, probe, None, late + 60);
    assert!(keeper_looks(&db, &os, late + 60).landing_stalled.is_some());
    let again = wait_for_news(
        &store,
        woken.cursor,
        LONG_ENOUGH_TO_SEE_OLD_NEWS,
        &clock,
        &BTreeMap::new(),
        &|| {},
    )
    .unwrap();
    assert!(!again.woke, "told once: {:?}", again.items);

    let landed = late + 100;
    asked_github(&store, first.0, probe, Some(MERGED), landed);
    assert_eq!(keeper_looks(&db, &os, landed).landing_stalled, None);
    assert_eq!(
        stalls_told(&store, before, landed),
        Vec::<String>::new(),
        "a stall that is over wakes nobody"
    );

    end_step(&store, first, MERGED, landed + LATE - 10);
    begin_step(
        &store,
        first,
        tracker::PULL_REQUEST_LANDED_STEP,
        r#"{"number":7,"commit":"abc123"}"#,
        landed + LATE - 10,
    );
    end_step(&store, first, r#"{"commit":"abc123"}"#, landed + LATE - 10);
    asked_github(&store, second, probe, None, landed + LATE);
    let stalled = keeper_looks(&db, &os, landed + LATE)
        .landing_stalled
        .unwrap();
    assert_eq!(
        stalled.since,
        at(landed),
        "a landing counts from when GitHub said so, not from when a lane got to it"
    );
    assert_eq!(
        stalls_told(&store, woken.cursor, landed + LATE),
        [stalled.says],
        "landing that stalls anew is told anew"
    );
}

const CONFLICTS: &str = r#"{"pr":"conflicts"}"#;

fn repaired_after_a_conflict(store: &mut Store, held: (UnitId, u32), second: i64) {
    let resumed = Tracker::new(store)
        .resume("lane-1", TTL, at(second))
        .unwrap();
    assert!(
        matches!(&resumed, tracker::Resume::Resumed(claim) if (claim.unit.id, claim.attempt) == held),
        "{resumed:?}"
    );
    end_step(store, held, CONFLICTS, second);
    sent_back_for_a_conflict(store, held, 7, second);
}

fn waits_again(store: &mut Store, held: (UnitId, u32), head: &str, second: i64) {
    step(store, held, PUSH, "{}", second);
    wait_for_the_merge_of(head, store, held, lane::STACK_LANDER_PR_PROBE, second);
}

#[test]
fn a_stall_wakes_once_however_often_its_pull_request_goes_round_until_one_lands() {
    let db = Db::new();
    let mut store = db.store();
    let os = members_that_keep_running();
    up(&mut store, 0);
    let probe = lane::STACK_LANDER_PR_PROBE;
    let round = passes_and_waits(&mut store, "Repair parser", probe, 10);
    let late = 10 + LATE;
    let before = Cursor::now(store.sql().unwrap(), Cursor::START, at(late)).unwrap();
    asked_github(&store, round.0, probe, None, late);
    let stalled = keeper_looks(&db, &os, late).landing_stalled;
    assert!(stalled.is_some());
    let clock = VirtualClock::new(at(late));
    let woken = wait_for_news(&store, before, WAIT, &clock, &BTreeMap::new(), &|| {}).unwrap();
    assert!(woken.woke);

    let rounds = [
        ("abc", "def", late + 100),
        ("def", "fed", late + 200 + LATE),
    ];
    for (in_conflict, repaired, sent_back) in rounds {
        asked_github_of(
            in_conflict,
            &store,
            round.0,
            probe,
            Some(CONFLICTS),
            sent_back,
        );
        assert_eq!(
            keeper_looks(&db, &os, sent_back).landing_stalled,
            stalled,
            "GitHub reports the conflict"
        );
        repaired_after_a_conflict(&mut store, round, sent_back + 1);
        assert_eq!(
            keeper_looks(&db, &os, sent_back + 2).landing_stalled,
            stalled,
            "a lane repairs it"
        );
        waits_again(&mut store, round, repaired, sent_back + 3);
        for waited in [0, LATE] {
            let second = sent_back + 3 + waited;
            asked_github_of(repaired, &store, round.0, probe, None, second);
            assert_eq!(keeper_looks(&db, &os, second).landing_stalled, stalled);
            let clock = VirtualClock::new(at(second));
            let again = wait_for_news(
                &store,
                woken.cursor,
                LONG_ENOUGH_TO_SEE_OLD_NEWS,
                &clock,
                &BTreeMap::new(),
                &|| {},
            )
            .unwrap();
            assert!(!again.woke, "nothing landed: {:?}", again.items);
        }
    }

    let landed = late + 1000 + 2 * LATE;
    let (other, _) = passes_and_waits(&mut store, "Update guide", probe, landed - 1);
    asked_github(&store, other, probe, Some(MERGED), landed);
    assert_eq!(keeper_looks(&db, &os, landed).landing_stalled, None);
    asked_github_of("fed", &store, round.0, probe, None, landed + LATE);
    assert!(
        keeper_looks(&db, &os, landed + LATE)
            .landing_stalled
            .is_some()
    );
    let clock = VirtualClock::new(at(landed + LATE));
    let anew = wait_for_news(&store, woken.cursor, WAIT, &clock, &BTreeMap::new(), &|| {}).unwrap();
    assert!(anew.woke, "landing that stalls after a landing is new");
}

#[test]
fn a_repaired_pull_request_waits_for_the_stack_lander_from_when_it_was_handed_over_again() {
    let db = Db::new();
    let mut store = db.store();
    let os = members_that_keep_running();
    up(&mut store, 0);
    let probe = lane::STACK_LANDER_PR_PROBE;
    let repaired = passes_and_waits(&mut store, "Repair parser", probe, 10);
    let late = 10 + LATE;
    asked_github(&store, repaired.0, probe, Some(CONFLICTS), late - 100);
    repaired_after_a_conflict(&mut store, repaired, late - 90);
    let again = late - 60;
    waits_again(&mut store, repaired, "def", again);
    let stalled_at = |second: i64| {
        asked_github_of("def", &store, repaired.0, probe, None, second);
        keeper_looks(&db, &os, second).landing_stalled
    };
    assert_eq!(stalled_at(late), None, "it has waited for one minute");
    assert_eq!(stalled_at(again + LATE - 1), None);
    assert_eq!(stalled_at(again + LATE).unwrap().since, at(again));
}

#[test]
fn a_pull_request_that_waited_all_along_stalls_landing_though_an_older_one_was_just_repaired() {
    let db = Db::new();
    let mut store = db.store();
    let os = members_that_keep_running();
    up(&mut store, 0);
    let probe = lane::STACK_LANDER_PR_PROBE;
    let repaired = passes_and_waits(&mut store, "Repair parser", probe, 10);
    let late = 20 + LATE;
    asked_github(&store, repaired.0, probe, Some(CONFLICTS), 15);
    repaired_after_a_conflict(&mut store, repaired, 16);
    let (waited, _) = passes_and_waits(&mut store, "Update guide", probe, 20);
    waits_again(&mut store, repaired, "def", late - 60);
    asked_github_of("def", &store, repaired.0, probe, None, late);
    asked_github(&store, waited, probe, None, late);
    let stalled = keeper_looks(&db, &os, late).landing_stalled.unwrap();
    assert_eq!(stalled.since, at(20));
    assert!(
        stalled.says.contains("the oldest #7 \"Update guide\""),
        "{}",
        stalled.says
    );
}

struct Checkout {
    dir: tempfile::TempDir,
    repo: lane::Repo,
}

impl Checkout {
    fn new() -> Checkout {
        let dir = tempfile::tempdir().unwrap();
        let repo = lane::Repo::new(dir.path());
        let checkout = Checkout { dir, repo };
        checkout.git(&["init", "-q"], 0);
        checkout
    }

    fn git(&self, args: &[&str], second: i64) -> String {
        let date = format!("@{} +0000", at(second).as_second());
        let ran = std::process::Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(self.dir.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_COMMITTER_DATE", date)
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn fetches_a_landing(&self, second: i64) {
        let message = format!("landed elsewhere at {second}");
        self.git(&["commit", "-q", "--allow-empty", "-m", &message], second);
        self.git(&["update-ref", "refs/remotes/origin/main", "HEAD"], second);
    }

    fn landers(&self) -> Landers<'_> {
        Landers {
            fetched_base: Some(super::FetchedBase {
                repo: &self.repo,
                read_within: std::time::Duration::from_secs(60),
            }),
            ..NO_SCOPES
        }
    }

    fn status(&self, db: &Db, os: &test_services::Scripted, second: i64) -> super::Status {
        status(&mut db.store(), os, at(second), None, &self.landers(), None).unwrap()
    }
}

#[test]
fn another_factorys_landing_keeps_every_alarm_of_stopped_landing_quiet_for_the_whole_limit() {
    const MINUTE: i64 = 60;
    let probe = lane::STACK_LANDER_PR_PROBE;
    for own_landing in [Some(5 * MINUTE), None] {
        let db = Db::new();
        let mut store = db.store();
        let os = members_that_keep_running();
        let checkout = Checkout::new();
        up(&mut store, 0);
        checkout.fetches_a_landing(1);
        let (unit, _) = passes_and_waits(&mut store, "Repair parser", probe, 10);
        if let Some(second) = own_landing {
            land(&mut store, "land its own", second);
        }
        let keeper_looks = |second: i64| {
            asked_github(&db.store(), unit, probe, None, second);
            keeper_keeps(&mut db.store(), &db, &os, Some(&checkout.repo), second);
            checkout.status(&db, &os, second)
        };
        let is_quiet = |shown: &super::Status| {
            assert_eq!(shown.landing_stalled, None);
            assert_eq!(landing_keys(shown), ["finished_not_landing:7"]);
            let reason = reason_of(shown, "finished_not_landing:7");
            assert!(reason.ends_with("Other work has landed since."), "{reason}");
            assert_eq!(shown.faults_not_over, Vec::<String>::new());
        };

        let elsewhere = 34 * MINUTE;
        checkout.fetches_a_landing(elsewhere);
        is_quiet(&keeper_looks(own_landing.unwrap_or(10) + LATE));
        is_quiet(&keeper_looks(elsewhere + LATE - 1));

        let stands_still = elsewhere + LATE;
        asked_github(&store, unit, probe, None, stands_still);
        let before_the_keeper = checkout.status(&db, &os, stands_still);
        let stopped = |shown: &super::Status| {
            let mut faults = shown.faults.iter();
            faults
                .find(|fault| fault.key == "landing_stopped")
                .map(|fault| fault.since)
        };
        assert_eq!(stopped(&before_the_keeper), Some(at(elsewhere)));
        let stalled = keeper_looks(stands_still);
        assert_eq!(stalled.landing_stalled.unwrap().since, at(elsewhere));

        let again = stands_still + MINUTE;
        checkout.fetches_a_landing(again);
        is_quiet(&keeper_looks(again + MINUTE));
    }
}

#[test]
fn landing_that_stopped_still_shows_when_the_fetched_base_cannot_be_read() {
    let db = Db::new();
    let mut store = db.store();
    let os = members_that_keep_running();
    let mut checkout = Checkout::new();
    checkout.repo.branch = String::from("never-fetched");
    up(&mut store, 0);
    let probe = lane::STACK_LANDER_PR_PROBE;
    let (unit, _) = passes_and_waits(&mut store, "Repair parser", probe, 10);
    land(&mut store, "land its own", 20);
    asked_github(&store, unit, probe, None, 20 + LATE);
    let shown = checkout.status(&db, &os, 20 + LATE);
    assert_eq!(
        landing_keys(&shown),
        ["finished_not_landing:7", "landing_stopped"]
    );
}

#[test]
fn a_stall_is_over_once_the_late_pull_request_it_told_of_is_over() {
    let db = Db::new();
    let mut store = db.store();
    let os = members_that_keep_running();
    up(&mut store, 0);
    let merged_by_its_lane = passes_and_waits(&mut store, "Merge itself", lane::PR_PROBE, 10);
    let probe = lane::STACK_LANDER_PR_PROBE;
    let round = passes_and_waits(&mut store, "Repair parser", probe, 10);
    let late = 10 + LATE;
    asked_github(&store, merged_by_its_lane.0, lane::PR_PROBE, None, late);
    asked_github(&store, round.0, probe, None, late);
    assert!(keeper_looks(&db, &os, late).landing_stalled.is_some());
    asked_github(&store, round.0, probe, Some(CONFLICTS), late + 1);
    assert!(keeper_looks(&db, &os, late + 1).landing_stalled.is_some());
    Tracker::new(&mut store)
        .drop_unit(round.0, "not wanted", at(late + 2))
        .unwrap();
    assert_eq!(
        keeper_looks(&db, &os, late + 2).landing_stalled,
        None,
        "the one left never waited for a stack lander"
    );
}

#[test]
fn the_time_a_lone_change_may_wait_for_company_does_not_count_as_a_stall() {
    const COMPANY: SignedDuration = SignedDuration::from_mins(10);
    let limit = lane::landing_limit(Some(COMPANY));
    assert_eq!(limit, lane::LANDING_LIMIT + COMPANY);
    assert_eq!(lane::landing_limit(None), lane::LANDING_LIMIT);
    let landers = Landers {
        landing_limit: limit,
        ..NO_SCOPES
    };
    let db = Db::new();
    let mut store = db.store();
    let os = members_that_keep_running();
    up(&mut store, 0);
    let probe = lane::STACK_LANDER_PR_PROBE;
    let (unit, _) = passes_and_waits(&mut store, "Repair parser", probe, 10);
    let company = 10 + LATE + COMPANY.as_secs();
    for (second, stalls) in [(company - 1, false), (company, true)] {
        asked_github(&store, unit, probe, None, second);
        let clock = VirtualClock::new(at(second));
        let output = db.path.with_file_name("jobs");
        let build = os::Build::of(b"the build this test runs");
        let launch = |_: lane::Member, _: &tracker::Run| job_request("member", "/", &output);
        let installed = |_: &Path| Ok(build.clone());
        lane::Keeper::new(&mut store, &os, &clock, &launch, build.clone(), &installed)
            .landings_stall_after(limit)
            .keep(&mut || Ok(()))
            .unwrap();
        let shown = status(&mut store, &os, at(second), None, &landers, None).unwrap();
        let late = shown
            .faults
            .iter()
            .any(|fault| fault.key == "finished_not_landing:7");
        assert_eq!(
            (shown.landing_stalled.is_some(), late),
            (stalls, stalls),
            "{second}"
        );
    }
}

#[test]
fn landing_has_not_stalled_while_github_does_not_answer_or_no_stack_lander_elsewhere_is_waited_for()
{
    let db = Db::new();
    let mut store = db.store();
    let os = members_that_keep_running();
    up(&mut store, 0);
    let late = 10 + LATE;
    let (merged_by_its_lane, _) = passes_and_waits(&mut store, "Merge itself", lane::PR_PROBE, 10);
    asked_github(&store, merged_by_its_lane, lane::PR_PROBE, None, late);
    assert_eq!(keeper_looks(&db, &os, late).landing_stalled, None);

    let probe = lane::STACK_LANDER_PR_PROBE;
    let (unit, _) = passes_and_waits(&mut store, "Repair parser", probe, 20);
    let late = 20 + LATE;
    asked_github(&store, unit, probe, None, late);
    let answers = |error: Option<&str>| {
        store
            .sql()
            .unwrap()
            .execute(
                "UPDATE probe SET error = ?1 WHERE name = ?2",
                rusqlite::params![error, probe],
            )
            .unwrap();
    };
    answers(Some("could not resolve host: api.github.com"));
    assert_eq!(
        keeper_looks(&db, &os, late).landing_stalled,
        None,
        "this machine may be the one that lost its network"
    );
    answers(None);
    assert!(keeper_looks(&db, &os, late).landing_stalled.is_some());

    let keeps = |stack_lander: bool, second: i64| {
        let up = Up {
            stack_lander: Some(stack_lander),
            ..Up::default()
        };
        Runs::new(&mut db.store()).up(&up, at(second)).unwrap();
    };
    keeps(true, late + 1);
    assert_eq!(
        keeper_looks(&db, &os, late + 1).landing_stalled,
        None,
        "a run that keeps the stack lander shows it down or stuck itself"
    );
}

fn stopping(shown: &mut super::Status, second: i64) -> Option<&super::Fault> {
    shown.run.as_mut().unwrap().until = Some(at(second));
    shown.with_queue(shown.queue.clone());
    dry(shown)
}

#[test]
fn the_queue_runs_dry_at_the_rate_lanes_claimed_in_the_last_six_hours_of_the_run() {
    let db = Db::new();
    let mut store = db.store();
    for n in 0..12 {
        add(&mut store, &format!("task {n}"), &[], 0);
    }
    claim(&mut store, 1);
    up_with_lanes(&mut store, 3, 10);
    for second in [1000, 2000, 3000, 4000] {
        claim(&mut store, second);
    }
    Tracker::new(&mut store)
        .claim("owner-session", TTL, at(5000))
        .unwrap()
        .unwrap();
    let shown = with_all_work_listed(&mut store, &[41, 42], 10 + 2 * 3600);
    let runs_dry = shown.queue.runs_dry.unwrap();
    assert_eq!((runs_dry.takeable, runs_dry.claimed_an_hour), (8, 2.0));
    assert_eq!(runs_dry.at, Some(at(10 + 6 * 3600)));
    let text = crate::output::Render::human(&shown);
    assert!(
        text.contains("work for the lanes: 8 takeable units and issues for 3 running lanes; at the 2.0 an hour this machine's lanes claimed, the last goes at "),
        "{text}"
    );
    assert!(
        text.contains(", or sooner if lanes elsewhere take the same label\n"),
        "{text}"
    );
    let later = with_all_work_listed(&mut store, &[41, 42], 3000 + 6 * 3600);
    let two_claims = later.queue.runs_dry.unwrap();
    assert_eq!(two_claims.claimed_an_hour, 2.0 / 6.0);
    let quiet = with_all_work_listed(&mut store, &[41, 42], 4001 + 6 * 3600);
    let none = quiet.queue.runs_dry.unwrap();
    assert_eq!(
        (none.takeable, none.claimed_an_hour, none.at),
        (8, 0.0, None)
    );
    assert!(
        crate::output::Render::human(&quiet)
            .contains("8 takeable units and issues for 3 running lanes\n")
    );
}

#[test]
fn a_run_younger_than_thirty_minutes_gives_the_count_of_work_and_no_time() {
    let db = Db::new();
    let mut store = db.store();
    for title in ["a", "b", "c", "d"] {
        add(&mut store, title, &[], 0);
    }
    up_with_lanes(&mut store, 3, 0);
    for second in [1, 2, 3] {
        claim(&mut store, second);
    }
    let half_an_hour = 30 * 60;
    let mut young = with_all_work_listed(&mut store, &[], half_an_hour - 1);
    let runs_dry = young.queue.runs_dry.unwrap();
    assert_eq!((runs_dry.takeable, runs_dry.at), (1, None));
    let text = crate::output::Render::human(&young);
    assert!(
        text.contains("work for the lanes: 1 takeable unit or issue for 3 running lanes\n"),
        "{text}"
    );
    assert!(
        stopping(&mut young, half_an_hour + 3600).is_some(),
        "the fault still judges by the rate so far, at which the work ends before the run"
    );
    assert_eq!(stopping(&mut young, half_an_hour + 60), None);

    let old_enough = with_all_work_listed(&mut store, &[], half_an_hour);
    assert_eq!(
        old_enough.queue.runs_dry.unwrap().at,
        Some(at(half_an_hour + 600))
    );
}

#[test]
fn a_short_queue_is_no_fault_when_the_run_stops_before_it_would_empty() {
    let db = Db::new();
    let mut store = db.store();
    add(&mut store, "a", &[], 0);
    up_with_lanes(&mut store, 3, 0);
    let one = |issues: &[u64], second| with_all_work_listed(&mut db.store(), issues, second);
    assert!(dry(&one(&[], 700)).is_some());
    assert_eq!(dry(&one(&[41, 42, 43, 44], 700)), None);
    assert_eq!(stopping(&mut one(&[], 700), 700 + 3600), None);

    claim(&mut store, 1000);
    let hour = 3600;
    assert_eq!(stopping(&mut one(&[41], 2 * hour), 3 * hour), None);
    assert_eq!(stopping(&mut one(&[41], 2 * hour), 4 * hour), None);
    let empties_first = stopping(&mut one(&[41], 2 * hour), 4 * hour + 1).is_some();
    assert!(
        empties_first,
        "one unit lasts two hours at one in two hours"
    );
    let empty_now = stopping(&mut one(&[], 2 * hour), 3 * hour).is_some();
    assert!(empty_now, "nothing is left and an hour is");
}

#[test]
fn queued_units_no_lane_can_take_do_not_fill_a_short_queue() {
    let db = Db::new();
    let mut store = db.store();
    let takeable = issue_unit(&mut store, 1, &[], 0);
    issue_unit(&mut store, 2, &[], 0);
    issue_unit(&mut store, 3, &[], 0);
    add(&mut store, "waits on task 1", &[On::Unit(takeable)], 0);
    add(&mut store, "waits on task 1 too", &[On::Unit(takeable)], 0);
    up_with_lanes(&mut store, 3, 0);
    let mut shown = running_lanes(&mut store, 700);
    let seen = super::QueueSeen {
        lists_all_work: true,
        listed: vec![listed_issues(&[1, 2, 5], 700)],
        held: vec![super::queue::HeldSeen {
            key: lane::issue_key("o/r", 2),
            pull_request: Some(9),
            url: None,
            head: None,
            permission_unknown: None,
            why: None,
            by: String::from("lane-1"),
            at: at(600),
        }],
        ..Default::default()
    };
    std::fs::write(
        store.state_dir().join(crate::issue_needs::ISSUE_WAITS),
        r#"["o/r#5 waits on the factory's hold"]"#,
    )
    .unwrap();
    shown.with_queue(super::queue(&mut store, at(700), &seen).unwrap());
    assert_eq!(shown.queue.held_back.len(), 1);
    let queued = shown.queue.queued;
    assert_eq!(
        (
            queued.takeable,
            queued.waiting,
            queued.held_elsewhere,
            queued.stale
        ),
        (1, 2, 1, 1)
    );
    assert_eq!(
        dry(&shown).unwrap().reason,
        "The queue holds 1 takeable unit or issue for 3 running lanes: approve or add work, or run fewer lanes."
    );
}

#[test]
fn a_removed_lane_still_ending_its_unit_needs_no_more_work() {
    let db = Db::new();
    let mut store = db.store();
    up_with_lanes(&mut store, 5, 0);
    let lowered_to = |lanes, issues: &[u64]| {
        let mut shown = with_all_work_listed(&mut db.store(), issues, 700);
        assert!(dry(&shown).is_some());
        shown.run.as_mut().unwrap().lanes = lanes;
        shown.with_queue(shown.queue.clone());
        assert_eq!(shown.lanes.iter().filter(|lane| lane.running).count(), 5);
        shown
    };
    assert_eq!(dry(&lowered_to(2, &[1, 2, 3])), None);
    let short = lowered_to(2, &[1]);
    assert!(dry(&short).unwrap().reason.contains("for 2 running lanes"));
}

#[test]
fn finished_work_is_late_while_github_cannot_be_asked() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let probe = lane::STACK_LANDER_PR_PROBE;
    let (unit, _) = passes_and_waits(&mut store, "Repair parser", probe, 10);
    asked_github(&store, unit, probe, None, 10 + LATE);
    store
        .sql()
        .unwrap()
        .execute("UPDATE probe SET error = 'not signed in'", [])
        .unwrap();
    assert_eq!(not_landing(&mut store, 10 + LATE).unwrap().since, at(10));
}

fn attend(store: &mut Store, name: &str, second: i64) -> tracker::Attends {
    tracker::Attendance::new(store)
        .attend(name, at(second))
        .unwrap()
}

fn waits_as(store: &mut Store, name: &str, clock: &VirtualClock) -> super::NewsShown {
    let after = Cursor::now(store.sql().unwrap(), Cursor::START, clock.now()).unwrap();
    super::wait_for_news_as(store, name, after, WAIT, clock, &BTreeMap::new(), &|| {}).unwrap()
}

fn attended_at(store: &mut Store, second: i64) -> (serde_json::Value, String) {
    let shown = status(
        store,
        &test_services::Scripted::new(),
        at(second),
        None,
        &NO_SCOPES,
        None,
    )
    .unwrap();
    let text = crate::output::Render::human(&shown);
    (
        serde_json::to_value(&shown).unwrap()["attended"].take(),
        text,
    )
}

fn local_minute(second: i64) -> String {
    at(second)
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .strftime("%H:%M")
        .to_string()
}

#[test]
fn a_run_is_attended_until_five_minutes_after_its_overseers_wait_ended() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    holds_a_claim(&mut store, 1);
    assert_eq!(attend(&mut store, "a", 2).before, None);
    let (json, text) = attended_at(&mut store, 3);
    assert_eq!(json["waiting_until"], json!(null));
    assert!(text.contains("  attended by a since "), "{text}");

    let clock = VirtualClock::new(at(10));
    let shown = waits_as(&mut store, "a", &clock);
    assert!(!shown.woke && shown.superseded_by.is_none());
    assert_eq!(clock.now(), at(310));

    for second in [20, 310, 609] {
        let (json, text) = attended_at(&mut store, second);
        assert_eq!(
            json,
            json!({
                "by": "a",
                "attended_at": at(2),
                "waiting_until": at(310),
                "unattended_since": null,
            })
        );
        let says = format!(
            "  attended by a, waiting for news until {}\n",
            local_minute(310)
        );
        assert!(text.contains(&says), "{text}");
    }
    let (json, text) = attended_at(&mut store, 610);
    assert_eq!(json["unattended_since"], json!(at(310)));
    let says = format!("  unattended since {}; a was", local_minute(310));
    assert!(text.contains(&says), "{text}");
}

#[test]
fn an_overseer_who_attends_and_never_waits_leaves_the_run_unattended() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    attend(&mut store, "a", 2);
    assert_eq!(
        attended_at(&mut store, 301).0["unattended_since"],
        json!(null)
    );
    assert_eq!(
        attended_at(&mut store, 302).0["unattended_since"],
        json!(at(2))
    );
}

#[test]
fn a_wait_by_a_replaced_overseer_ends_at_once_and_leaves_the_new_one_in_place() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    attend(&mut store, "a", 1);
    let replaced = attend(&mut store, "b", 2);
    assert_eq!(replaced.before.unwrap().by, "a");
    ask(&mut store, "which", "Which way?", 3);
    assert!(
        read_news(&store, Cursor::START, at(10), &BTreeMap::new())
            .unwrap()
            .woke
    );

    let clock = VirtualClock::new(at(10));
    let shown = super::wait_for_news_as(
        &mut store,
        "a",
        Cursor::START,
        WAIT,
        &clock,
        &BTreeMap::new(),
        &|| {},
    )
    .unwrap();
    assert_eq!(clock.now(), at(10));
    assert_eq!(
        serde_json::to_value(&shown).unwrap(),
        json!({
            "after": Cursor::START,
            "cursor": Cursor::START,
            "woke": false,
            "items": [],
            "superseded_by": "b",
        })
    );
    let (json, _) = attended_at(&mut store, 11);
    assert_eq!(
        (&json["by"], &json["waiting_until"]),
        (&json!("b"), &json!(null)),
        "only attend names an overseer: a wait by another name must leave the record alone"
    );
}

#[test]
fn a_wait_under_way_ends_at_the_next_look_once_another_attends() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    holds_a_claim(&mut store, 1);
    attend(&mut store, "a", 2);
    let clock = VirtualClock::new(at(10));
    let path = db.path.clone();
    clock.on_sleep(move |_| {
        attend(&mut open(&path), "b", 11);
    });
    let shown = waits_as(&mut store, "a", &clock);
    assert_eq!(shown.superseded_by.as_deref(), Some("b"));
    assert_eq!(clock.now().duration_since(at(10)), NEWS_POLL);
}

#[test]
fn a_new_run_has_no_overseer_until_one_attends() {
    let db = Db::new();
    let mut store = db.store();
    let none = tracker::Attendance::new(&mut store)
        .attend("a", at(0))
        .unwrap_err();
    assert!(matches!(none, tracker::Error::NoOpenRun), "{none}");
    let first = up(&mut store, 0);
    attend(&mut store, "a", 1);
    assert!(Runs::new(&mut store).close(&first, || at(2)).unwrap());
    let (json, text) = attended_at(&mut store, 3);
    assert_eq!(json, json!(null));
    assert!(!text.contains("attended"), "{text}");

    let second = up(&mut store, 4);
    assert_ne!(first.id, second.id);
    let (json, text) = attended_at(&mut store, 5);
    assert_eq!(json, json!(null));
    assert!(
        text.contains("  no overseer has attended this run\n"),
        "{text}"
    );
    let refused = tracker::Attendance::new(&mut store)
        .wait("a", at(60), at(6))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("run `attend a` first"), "{refused}");
    assert_eq!(attended_at(&mut store, 7).0, json!(null));

    assert_eq!(attend(&mut store, "b", 8).before, None);
    assert_eq!(attended_at(&mut store, 9).0["by"], json!("b"));
}

#[test]
fn attending_and_waiting_do_not_tell_again_that_all_waits_on_the_owner() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    stick(&mut store, "fix the parser", 1);
    let clock = VirtualClock::new(at(10));
    let told = read_news(&store, Cursor::START, clock.now(), &BTreeMap::new()).unwrap();
    assert!(
        told.items
            .iter()
            .any(|told| told.item.kind == NewsKind::AllWaitOnTheOperator)
    );
    attend(&mut store, "a", 11);
    let shown = super::wait_for_news_as(
        &mut store,
        "a",
        told.cursor,
        WAIT,
        &clock,
        &BTreeMap::new(),
        &|| {},
    )
    .unwrap();
    assert!(
        shown.items.is_empty(),
        "an overseer's own wait would wake it forever: {:?}",
        shown.items
    );
    assert_eq!(clock.now().duration_since(at(10)), WAIT);
}

const GATE: &str = "cargo xtask check";
const LAUNCHED: i64 = 10_000;

fn ran_for_minutes(store: &mut Store, os: &test_services::Scripted, minutes: &[i64], code: i32) {
    for (run, minutes) in (0..).zip(minutes) {
        let from = run * 1000;
        ran_as(
            store,
            os,
            GATE,
            &format!("/tree-{run}"),
            (from, from + minutes * 60),
            code,
            BTreeMap::new(),
        );
    }
}

fn runs_the_gate(
    store: &mut Store,
    os: &test_services::Scripted,
    tag: Option<String>,
) -> jobs::Job {
    let output = tempfile::tempdir().unwrap();
    let mut request = job_request(GATE, "/tree-now", output.path());
    request.tag = tag;
    let mut jobs = jobs::Jobs::new(store, os);
    let job = jobs.launch(&request, "lane", at(LAUNCHED)).unwrap();
    os.set(
        &job.name,
        os::Observed::Running {
            pid: 7,
            memory_in_use: None,
        },
    );
    jobs.observe(job.id, at(LAUNCHED)).unwrap()
}

fn outlasting(store: &mut Store, os: &dyn os::Os, minutes: i64) -> Vec<super::Fault> {
    status(
        store,
        os,
        at(LAUNCHED + minutes * 60),
        None,
        &NO_SCOPES,
        None,
    )
    .unwrap()
    .faults
    .into_iter()
    .filter(|fault| fault.key.starts_with("outlasting:"))
    .collect()
}

#[test]
fn a_job_is_a_fault_once_it_runs_over_twice_the_longest_of_its_commands_last_five_good_runs() {
    let db = Db::new();
    let mut store = db.store();
    let os = test_services::Scripted::new();
    let (unit, attempt) = claimed(&mut store, "Repair parser", 0);
    ran_for_minutes(&mut store, &os, &[15, 9, 14, 10, 12, 11], 0);
    let job = runs_the_gate(
        &mut store,
        &os,
        Some(format!("t{unit}.a{attempt}.e1.c0.r1")),
    );
    for minutes in [20, 28] {
        assert_eq!(
            outlasting(&mut store, &os, minutes),
            [],
            "{minutes} minutes"
        );
    }
    assert_eq!(
        outlasting(&mut store, &os, 30),
        [super::Fault {
            key: format!("outlasting:{}", job.name),
            since: at(LAUNCHED + 28 * 60),
            reason: format!(
                "\"Repair parser\" (unit {unit}) has run `cargo xtask check` for 30m, more than twice the longest of its last 5 good runs, which took 9m to 14m."
            ),
        }]
    );
    os.set(
        &job.name,
        os::Observed::Ended(os::End {
            how: os::How::Exited { code: 0 },
            ended_at: Some(at(LAUNCHED + 31 * 60)),
            memory_peak: None,
            cpu_ns: None,
            timed_out: false,
            asleep: None,
        }),
    );
    assert_eq!(
        outlasting(&mut store, &os, 40),
        [],
        "a job that has ended is no fault, even before its lane has seen it end"
    );
}

#[test]
fn time_the_machine_slept_is_not_counted_against_a_job_that_runs() {
    const HOURS_ASLEEP: i64 = 8;
    let db = Db::new();
    let mut store = db.store();
    let os = test_services::Scripted::new();
    let (unit, attempt) = claimed(&mut store, "Repair parser", 0);
    ran_for_minutes(&mut store, &os, &[8, 8, 8], 0);
    let tag = format!("t{unit}.a{attempt}.e1.c0.r1");
    let job = runs_the_gate(&mut store, &os, Some(tag));
    let slept = HOURS_ASLEEP * 60;
    assert_eq!(outlasting(&mut store, &os, slept + 8).len(), 1);
    os.set_asleep(
        &job.name,
        std::time::Duration::from_secs(slept.unsigned_abs() * 60),
    );
    assert_eq!(outlasting(&mut store, &os, slept + 8), []);
    let faults = outlasting(&mut store, &os, slept + 20);
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].since, at(LAUNCHED + (slept + 16) * 60));
    assert!(
        faults[0]
            .reason
            .contains("for 20m, not counting 8h the machine slept, more than twice"),
        "{}",
        faults[0].reason
    );
}

#[test]
fn a_lane_and_a_lander_on_a_job_show_how_long_it_has_run_and_what_its_good_runs_took() {
    for holder in ["lane-1", "lander"] {
        let db = Db::new();
        let mut store = db.store();
        let os = test_services::Scripted::new();
        up(&mut store, 0);
        add(&mut store, "Repair parser", &[], 0);
        let Ok(claim) = Tracker::new(&mut store).claim(holder, TTL, at(0)).unwrap() else {
            panic!("nothing to claim");
        };
        let unit = (claim.unit.id, claim.attempt);
        ran_for_minutes(&mut store, &os, &[4, 3, 6], 0);
        ran_for_minutes(&mut store, &os, &[1, 1], 2);
        begin_step(&store, unit, lane::CHECK_STEP, "{}", LAUNCHED);
        let tag = lane::step_tag(unit.0, unit.1, 0);
        let job = runs_the_gate(&mut store, &os, Some(tag));
        let now = at(LAUNCHED + 4 * 60);
        let shown = status(&mut store, &os, now, None, &NO_SCOPES, None).unwrap();
        let text = crate::output::Render::human(&shown);
        let line = format!(
            "  {holder}: down, unit {} at attempt {}, check since {} (job {}: 4m so far; its last 3 good runs took 3m to 6m)\n",
            unit.0,
            unit.1,
            super::clock_time(at(LAUNCHED)),
            job.id
        );
        assert!(text.contains(&line), "{line}{text}");
        let of_holder = shown.members().find(|line| line.lane == holder).unwrap();
        assert_eq!(
            serde_json::to_value(of_holder).unwrap()["step_job"],
            json!({
                "id": job.id,
                "so_far": "PT4M",
                "earlier_good_runs": { "count": 3, "shortest": "PT3M", "longest": "PT6M" },
            })
        );
    }
}

#[test]
fn a_lane_whose_command_never_ran_well_says_so_and_one_on_a_session_or_an_ended_job_says_nothing() {
    for (kind, ended, says) in [
        (
            lane::CHECK_STEP,
            false,
            Some("4m so far; its command has no earlier good run"),
        ),
        (lane::CHECK_STEP, true, None),
        (lane::SESSION_STEP, false, None),
    ] {
        let db = Db::new();
        let mut store = db.store();
        let os = test_services::Scripted::new();
        up(&mut store, 0);
        let (unit, attempt) = claimed(&mut store, "Repair parser", 0);
        ran_for_minutes(&mut store, &os, &[1, 1], 2);
        begin_step(&store, (unit, attempt), kind, "{}", LAUNCHED);
        let job = runs_the_gate(&mut store, &os, Some(lane::step_tag(unit, attempt, 0)));
        if ended {
            os.set(
                &job.name,
                os::Observed::Ended(os::End {
                    how: os::How::Exited { code: 0 },
                    ended_at: Some(at(LAUNCHED + 60)),
                    memory_peak: None,
                    cpu_ns: None,
                    timed_out: false,
                    asleep: None,
                }),
            );
        }
        let now = at(LAUNCHED + 4 * 60);
        let shown = status(&mut store, &os, now, None, &NO_SCOPES, None).unwrap();
        assert_eq!(
            shown.lanes[0].step_job.as_ref().map(|job| job.in_words()),
            says.map(|says| format!("job {}: {says}", job.id)),
            "{kind}, ended: {ended}"
        );
    }
}

#[test]
fn the_stack_lander_shows_the_same_of_the_gate_it_runs() {
    let db = Db::new();
    let mut store = db.store();
    let os = test_services::Scripted::new();
    let run = Runs::new(&mut store)
        .up(
            &Up {
                lanes: Some(1),
                stack_lander: Some(true),
                ..Up::default()
            },
            at(0),
        )
        .unwrap()
        .run;
    ran_for_minutes(&mut store, &os, &[4, 3, 6], 0);
    let tag = lane::stack_gate_job_tag(Some(run.id), "abc", at(LAUNCHED));
    let job = runs_the_gate(&mut store, &os, Some(tag));
    let now = at(LAUNCHED + 4 * 60);
    let shown = status(&mut store, &os, now, None, &NO_SCOPES, None).unwrap();
    let text = crate::output::Render::human(&shown);
    let says = format!(
        "stack-lander: down (job {}: 4m so far; its last 3 good runs took 3m to 6m)\n",
        job.id
    );
    assert!(text.contains(&says), "{text}");
}

#[test]
fn two_good_runs_and_any_number_of_failed_ones_do_not_show_how_long_a_command_takes() {
    let db = Db::new();
    let mut store = db.store();
    let os = test_services::Scripted::new();
    let (unit, attempt) = claimed(&mut store, "Repair parser", 0);
    ran_for_minutes(&mut store, &os, &[9, 14], 0);
    ran_for_minutes(&mut store, &os, &[1, 1, 1, 1, 1], 2);
    runs_the_gate(
        &mut store,
        &os,
        Some(format!("t{unit}.a{attempt}.e1.c0.r1")),
    );
    assert_eq!(outlasting(&mut store, &os, 300), []);
    ran_for_minutes(&mut store, &os, &[10], 0);
    let faults = outlasting(&mut store, &os, 300);
    assert_eq!(faults.len(), 1);
    assert!(
        faults[0]
            .reason
            .contains("its last 3 good runs, which took 9m to 14m"),
        "failed runs are left out of the lengths: {}",
        faults[0].reason
    );
}

#[test]
fn only_a_units_job_that_no_silence_limit_ends_is_called_outlasting() {
    for (kind, outlasts) in [
        (Some("check"), true),
        (Some("session"), false),
        (Some("review"), false),
        (None, false),
    ] {
        let db = Db::new();
        let mut store = db.store();
        let os = test_services::Scripted::new();
        let (unit, attempt) = claimed(&mut store, "Repair parser", 0);
        ran_for_minutes(&mut store, &os, &[9, 10, 14], 0);
        if let Some(kind) = kind {
            begin_step(&store, (unit, attempt), kind, "{}", LAUNCHED);
        }
        runs_the_gate(
            &mut store,
            &os,
            kind.map(|_| format!("t{unit}.a{attempt}.s0")),
        );
        assert_eq!(
            !outlasting(&mut store, &os, 30).is_empty(),
            outlasts,
            "{kind:?}"
        );
    }
}

fn held_by(job: Option<&os::JobName>) -> Option<os::HeldFolder> {
    Some(os::HeldFolder {
        folder: PathBuf::from("/tree/target/debug"),
        holder: Some(os::FolderHolder {
            pid: 9,
            job: job.cloned(),
        }),
    })
}

#[test]
fn time_spent_waiting_for_a_build_folder_is_no_running_time_of_this_job_or_of_earlier_ones() {
    let db = Db::new();
    let mut store = db.store();
    let os = test_services::Scripted::new();
    let (unit, attempt) = claimed(&mut store, "Repair parser", 0);
    ran_for_minutes(&mut store, &os, &[9, 14], 0);
    let command: Vec<String> = GATE.split(' ').map(String::from).collect();
    let output = tempfile::tempdir().unwrap();
    let mut jobs = jobs::Jobs::new(&mut store, &os);
    let long_wait = jobs
        .launch(
            &job_request(GATE, "/tree-w", output.path()),
            "lane",
            at(3000),
        )
        .unwrap();
    assert_eq!(long_wait.spec.command, command);
    let runs = os::Observed::Running {
        pid: 8,
        memory_in_use: None,
    };
    os.set(&long_wait.name, runs);
    os.set_waits_for_folder(&long_wait.name, Ok(held_by(None)));
    jobs.observe(long_wait.id, at(3000)).unwrap();
    os.set_waits_for_folder(&long_wait.name, Ok(None));
    jobs.observe(long_wait.id, at(3000 + 50 * 60)).unwrap();
    os.set(
        &long_wait.name,
        os::Observed::Ended(os::End {
            how: os::How::Exited { code: 0 },
            ended_at: Some(at(3000 + 60 * 60)),
            memory_peak: None,
            cpu_ns: None,
            timed_out: false,
            asleep: None,
        }),
    );
    jobs.observe(long_wait.id, at(3000 + 60 * 60)).unwrap();

    let job = runs_the_gate(
        &mut store,
        &os,
        Some(format!("t{unit}.a{attempt}.e1.c0.r1")),
    );
    os.set_waits_for_folder(&job.name, Ok(held_by(Some(&long_wait.name))));
    jobs::Jobs::new(&mut store, &os)
        .observe(job.id, at(LAUNCHED + 60))
        .unwrap();
    for minutes in [30, 300] {
        assert_eq!(outlasting(&mut store, &os, minutes), []);
    }
    let shown = status(
        &mut store,
        &os,
        at(LAUNCHED + 300 * 60),
        None,
        &NO_SCOPES,
        None,
    )
    .unwrap();
    let why = format!(
        "job {} (`{GATE}`) holds the build folder /tree/target/debug, which job {} (`{GATE}`) waits for",
        long_wait.id, job.id
    );
    let text = crate::output::Render::human(&shown);
    let line = format!(
        "waits:\n  job {} waits since {} in unit {unit} \"Repair parser\": {why}\n",
        job.id,
        super::clock_time(at(LAUNCHED + 60))
    );
    assert!(text.contains(&line), "{text}");
    let json = serde_json::to_value(&shown).unwrap();
    let listed = &json["waits"]["folders"][0];
    assert_eq!(
        (&listed["job"], &listed["holder"], &listed["unit"]),
        (&json!(job.id), &json!(long_wait.id), &json!(unit)),
    );

    os.set_waits_for_folder(&job.name, Ok(None));
    jobs::Jobs::new(&mut store, &os)
        .observe(job.id, at(LAUNCHED + 301 * 60))
        .unwrap();
    assert_eq!(outlasting(&mut store, &os, 328), []);
    let faults = outlasting(&mut store, &os, 330);
    assert_eq!(
        faults,
        [super::Fault {
            key: format!("outlasting:{}", job.name),
            since: at(LAUNCHED + 328 * 60),
            reason: format!(
                "\"Repair parser\" (unit {unit}) has run `{GATE}` for 30m, not counting 5h it waited for a build folder, more than twice the longest of its last 3 good runs, which took 9m to 14m."
            ),
        }]
    );

    let again = LAUNCHED + 331 * 60;
    os.set_waits_for_folder(&job.name, Ok(held_by(Some(&long_wait.name))));
    jobs::Jobs::new(&mut store, &os)
        .observe(job.id, at(again))
        .unwrap();
    let shown = status(&mut store, &os, at(again), None, &NO_SCOPES, None).unwrap();
    let text = crate::output::Render::human(&shown);
    let line = format!(
        "waits:\n  job {} waits since {} in unit {unit} \"Repair parser\": {why}\n",
        job.id,
        super::clock_time(at(again))
    );
    assert!(text.contains(&line), "after 30m of work: {text}");
    assert_eq!(outlasting(&mut store, &os, 400), []);
}

#[test]
fn a_job_that_outlasts_its_command_says_so_when_it_has_used_next_to_no_processor_time() {
    let db = Db::new();
    let mut store = db.store();
    let os = test_services::Scripted::new();
    let (unit, attempt) = claimed(&mut store, "Repair parser", 0);
    ran_for_minutes(&mut store, &os, &[9, 10, 14], 0);
    let job = runs_the_gate(
        &mut store,
        &os,
        Some(format!("t{unit}.a{attempt}.e1.c0.r1")),
    );
    for (used, ends) in [
        (std::time::Duration::from_secs(600), "which took 9m to 14m."),
        (
            std::time::Duration::from_millis(130),
            "which took 9m to 14m. It has done nothing: it used 0.13 seconds of processor time and waits for no build folder, which is what a hang looks like.",
        ),
    ] {
        os.set_cpu_used(&job.name, used);
        let faults = outlasting(&mut store, &os, 30);
        assert_eq!(faults.len(), 1);
        assert!(faults[0].reason.ends_with(ends), "{}", faults[0].reason);
    }
}

struct RealJobs {
    os: os::Systemd,
    started: Vec<os::JobName>,
}

impl Drop for RealJobs {
    fn drop(&mut self) {
        for name in &self.started {
            let _ = os::Os::stop(&self.os, name);
            let _ = os::Os::forget(&self.os, name, None);
        }
    }
}

fn until(what: &str, mut happened: impl FnMut() -> bool) {
    for _ in 0..300 {
        if happened() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("not within 15 seconds: {what}");
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "reads who holds a lock from /proc")]
fn of_two_jobs_on_one_build_folder_the_second_is_a_fault_when_it_hangs_and_not_while_it_waits() {
    use os::Os;

    let dir = tempfile::tempdir().unwrap();
    let mut id = [0u8; 16];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").unwrap(), &mut id).unwrap();
    let mut store =
        crate::commands::open_a_store_of_a_test(&dir.path().join("state.db"), Uuid::from_bytes(id));
    let folder = dir.path().join("target/debug");
    std::fs::create_dir_all(&folder).unwrap();
    let lock = folder.join(".cargo-build-lock").display().to_string();
    let let_go = dir.path().join("let-go");
    let command = |words: &[&str]| {
        let mut request = job_request("", "/", dir.path());
        request.command = words.iter().map(|word| (*word).to_owned()).collect();
        request.stop_timeout = std::time::Duration::from_secs(1);
        request
    };
    let builds = command(&[
        "flock",
        &lock,
        "sh",
        "-c",
        test_services::wait_in_sh!(until r#"[ -e "$0" ]"#, "the test to let go of the folder"),
        &let_go.display().to_string(),
    ]);
    let mut hangs = command(&["sh", "-c", "flock \"$0\" true; exec sleep 600", &lock]);

    let (unit, attempt) = claimed(&mut store, "Repair parser", 0);
    let before = test_services::Scripted::new();
    for minutes in [10, 12, 14] {
        let mut jobs = jobs::Jobs::new(&mut store, &before);
        let job = jobs.launch(&hangs, "lane", at(0)).unwrap();
        let ended = os::End {
            how: os::How::Exited { code: 0 },
            ended_at: Some(at(minutes * 60)),
            memory_peak: None,
            cpu_ns: None,
            timed_out: false,
            asleep: None,
        };
        before.set(&job.name, os::Observed::Ended(ended));
        jobs.observe(job.id, at(minutes * 60)).unwrap();
    }

    let mut real = RealJobs {
        os: os::Systemd::new().admitting_apart_in(dir.path()),
        started: Vec::new(),
    };
    let launched = at(LAUNCHED);
    let first = jobs::Jobs::new(&mut store, &real.os)
        .launch(&builds, "lane", launched)
        .unwrap();
    real.started.push(first.name.clone());
    until("the first job holds the folder", || {
        os::read_flock_holders(Path::new(&lock)).is_ok_and(|held| !held.holding.is_empty())
    });
    hangs.tag = Some(format!("t{unit}.a{attempt}.e1.c0.r1"));
    let second = jobs::Jobs::new(&mut store, &real.os)
        .launch(&hangs, "lane", launched)
        .unwrap();
    real.started.push(second.name.clone());
    until("the second job waits for the folder", || {
        let mut jobs = jobs::Jobs::new(&mut store, &real.os);
        jobs.observe(second.id, launched).unwrap();
        jobs.folder_wait(second.id).unwrap().is_some()
    });

    assert_eq!(outlasting(&mut store, &real.os, 60), []);
    let waits = jobs::Jobs::new(&mut store, &real.os)
        .folder_wait(second.id)
        .unwrap()
        .unwrap();
    assert_eq!((waits.holder, waits.folder), (Some(first.id), folder));

    std::fs::write(&let_go, "").unwrap();
    until("the second job got the folder", || {
        real.os.waits_for_folder(&second.name) == Ok(None)
    });
    jobs::Jobs::new(&mut store, &real.os)
        .observe(second.id, at(LAUNCHED + 61 * 60))
        .unwrap();
    assert_eq!(outlasting(&mut store, &real.os, 61 + 27), []);
    let faults = outlasting(&mut store, &real.os, 61 + 30);
    assert_eq!(faults.len(), 1);
    for part in [
        "for 30m, not counting 1h 1m it waited for a build folder",
        "It has done nothing",
    ] {
        assert!(faults[0].reason.contains(part), "{}", faults[0].reason);
    }
}

#[test]
fn a_refused_sign_in_is_one_fault_from_the_first_refusal_until_a_session_is_served() {
    let db = Db::new();
    let mut store = db.store();
    let file = db._dir.path().join("usage.json");
    let ran = |second: i64| lane::SessionRan {
        launched_at: at(second),
        ended_at: at(second),
        was_served: false,
    };
    let faults = |store: &mut Store, second: i64| {
        let mut shown = running_lanes(store, second);
        shown.with_sign_ins([lane::Plan::Claude, lane::Plan::Claude], Some(&file));
        shown
            .faults
            .retain(|fault| fault.key.starts_with("sign_in"));
        shown.faults
    };
    lane::take_sign_in_refused(&file, "no token", ran(10), at(10)).unwrap();
    assert!(faults(&mut store, 11).is_empty(), "no run is open");
    Runs::new(&mut store)
        .up(
            &tracker::Up {
                lanes: Some(2),
                ..tracker::Up::default()
            },
            at(0),
        )
        .unwrap();
    let first = faults(&mut store, 11);
    assert_eq!(first.len(), 1);
    assert_eq!(
        (first[0].key.as_str(), first[0].since),
        ("sign_in:claude", at(10))
    );
    for part in ["claude", "sign-in", "no token", "claude auth login"] {
        assert!(first[0].reason.contains(part), "{}", first[0].reason);
    }
    lane::take_sign_in_refused(&file, "no token", ran(80), at(80)).unwrap();
    lane::take_outage(&file, "Unable to connect to API", ran(300), at(300)).unwrap();
    assert_eq!(faults(&mut store, 301), first);
    assert_eq!(
        faults(&mut store, 9000),
        first,
        "it stands while no lane waits"
    );
    lane::take_served(&file, at(9000), at(9000)).unwrap();
    assert!(faults(&mut store, 9001).is_empty());
}

#[test]
fn status_says_that_claims_are_held_and_reports_no_idle_lane_for_it_then_or_right_after() {
    let db = Db::new();
    let mut store = db.store();
    add(&mut store, "Repair parser", &[], 0);
    up_with_lanes(&mut store, 3, 1);
    let keys = |store: &mut Store, second: i64| -> Vec<String> {
        let shown = with_all_work_listed(store, &[], second);
        shown.faults.into_iter().map(|fault| fault.key).collect()
    };
    assert_eq!(keys(&mut store, 5000), ["idle_with_work", "queue_short"]);
    let clock = VirtualClock::new(at(4000));
    let hold = lane::ClaimHold::begin(
        store.state_dir(),
        "up waits to move the run onto wf build b",
        at(9000),
        &clock,
    )
    .unwrap();
    let shown = with_all_work_listed(&mut store, &[], 5000);
    assert_eq!(shown.faults, []);
    let until = super::clock_time(at(9000) + lane::LAST_LOOK_TAKES);
    let text = crate::output::Render::human(&shown);
    assert!(
        text.contains(&format!(
            "  new claims are held until {until} at the latest, since {}: up waits to move the run onto wf build b.",
            super::clock_time(at(4000))
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!("idle: new claims are held until {until}")),
        "{text}"
    );
    assert_eq!(
        serde_json::to_value(&shown).unwrap()["claims_held"]["since"],
        json!(at(4000))
    );
    clock.advance(SignedDuration::from_secs(1000));
    drop(hold);
    assert_eq!(
        keys(&mut store, 5001),
        ["queue_short"],
        "a lane held until a second ago is not one that sat idle since the run began"
    );
    assert_eq!(keys(&mut store, 5600), ["idle_with_work", "queue_short"]);
}

#[test]
fn status_says_lanes_hold_still_for_a_move_until_the_keeper_takes_the_run_there() {
    let db = Db::new();
    let mut store = db.store();
    add(&mut store, "Repair parser", &[], 0);
    up_with_lanes(&mut store, 3, 1);
    let (first, next) = (os::Build::of(b"first"), os::Build::of(b"next"));
    let run = Runs::new(&mut store).open_run().unwrap().unwrap();
    Runs::new(&mut store)
        .move_to_build(&run, &first, || at(4000))
        .unwrap();
    let onto = tracker::Onto {
        build: next.clone(),
        replayed: None,
    };
    let told = Runs::new(&mut store)
        .onto(onto)
        .up(&Up::default(), at(4100))
        .unwrap()
        .run;
    let shown = with_all_work_listed(&mut store, &[], 9000);
    let text = crate::output::Render::human(&shown);
    let holds = format!(
        "lanes and landers hold still for a move to wf build {next}, told by up at {}",
        super::clock_time(at(4100))
    );
    for part in [
        format!("  {holds}. "),
        String::from("run up again from that wf build"),
        format!("idle: {holds}"),
    ] {
        assert!(text.contains(&part), "{part}: {text}");
    }
    assert!(
        shown
            .faults
            .iter()
            .any(|fault| fault.key == "idle_with_work"),
        "a move that nothing ends is still reported: {:?}",
        shown.faults
    );
    assert_eq!(
        serde_json::to_value(&shown).unwrap()["run"]["moving"],
        json!({"to": next, "since": at(4100)})
    );
    Runs::new(&mut store)
        .move_to_build(&told, &next, || at(9000))
        .unwrap();
    let text = crate::output::Render::human(&with_all_work_listed(&mut store, &[], 9001));
    assert!(!text.contains("hold still"), "{text}");
}

#[test]
fn status_names_a_hold_set_by_hand_who_set_it_and_why_and_reports_no_idle_lane_for_it() {
    let db = Db::new();
    let mut store = db.store();
    add(&mut store, "Repair parser", &[], 0);
    up_with_lanes(&mut store, 3, 1);
    let run = Runs::new(&mut store).open_run().unwrap().unwrap().id;
    let dir = store.state_dir().to_owned();
    let overseer = tracker::Acting::new("overseer-1", "a game at noon").unwrap();
    lane::hold_by_hand(&dir, run, &overseer, None, at(4000)).unwrap();
    let shown = with_all_work_listed(&mut store, &[], 5000);
    assert_eq!(shown.faults, []);
    let text = crate::output::Render::human(&shown);
    for part in [
        "  overseer-1 holds new claims until go-on, since ",
        ": a game at noon. What is started goes on and lands",
        "idle: overseer-1 holds new claims until go-on (a game at noon)",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let json = serde_json::to_value(&shown).unwrap();
    assert_eq!(
        (&json["held_by_hand"]["by"], &json["held_by_hand"]["why"]),
        (&json!("overseer-1"), &json!("a game at noon"))
    );
    lane::go_on(&dir, run, &overseer, at(5000)).unwrap();
    let shown = with_all_work_listed(&mut store, &[], 5001);
    assert_eq!(shown.held_by_hand, None);
    assert!(
        shown
            .faults
            .iter()
            .all(|fault| fault.key != "idle_with_work"),
        "a lane held until a second ago is not one that sat idle since the run began"
    );
    let unnamed = tracker::Acting::default();
    lane::hold_by_hand(&dir, run, &unnamed, Some(at(9000)), at(5002)).unwrap();
    let text = crate::output::Render::human(&with_all_work_listed(&mut store, &[], 5003));
    let until = crate::up::local_time(at(9000));
    assert!(
        text.contains(&format!(
            "idle: the operator holds new claims until {until}, or go-on before that (no reason given)"
        )),
        "{text}"
    );
}

#[test]
fn status_says_that_the_run_ends_once_landed_and_names_what_it_waits_for() {
    let db = Db::new();
    let mut store = db.store();
    add(&mut store, "Repair parser", &[], 0);
    up_with_lanes(&mut store, 3, 1);
    Tracker::new(&mut store)
        .claim("lane-1", SignedDuration::from_hours(9), at(4))
        .unwrap()
        .unwrap();
    add(&mut store, "Never started", &[], 5);
    Runs::new(&mut store)
        .finish(Some(at(90_000)), at(6))
        .unwrap();
    let shown = with_all_work_listed(&mut store, &[], 5000);
    let text = crate::output::Render::human(&shown);
    for part in [
        String::from("until nothing is in flight (grace"),
        format!(
            "  the run ends once nothing is in flight any more, and at {} its grace",
            crate::up::local_time(at(90_000))
        ),
        String::from("    waits for unit 1 \"Repair parser\" (attempt 1, claimed)\n"),
    ] {
        assert!(text.contains(&part), "{part}: {text}");
    }
    let json = serde_json::to_value(&shown).unwrap();
    assert_eq!(json["finishing"]["waits_for"][0]["unit"], json!(1));
    assert_eq!(json["finishing"]["waits_for"][1], json!(null));
    Runs::new(&mut store).up(&Up::default(), at(5001)).unwrap();
    let shown = with_all_work_listed(&mut store, &[], 5002);
    assert_eq!(shown.finishing, None);
}

#[test]
fn status_shows_a_goal_lane_apart_with_its_goal_its_readings_and_who_started_it() {
    let db = Db::new();
    let mut store = db.store();
    let os = test_services::Scripted::new();
    let run = up(&mut store, 0);
    let overseer = tracker::Acting::new("overseer-1", "slow checks").unwrap();
    let mut runs = Runs::new(&mut store).acting(&overseer);
    let started = tracker::NewGoalLane {
        name: "trim-tests",
        label: "slow",
        kind: None,
        goal: "tests under 1475 seconds",
        reading: Some(1912.0),
    };
    let lane = runs.start_goal_lane(&started, at(1)).unwrap();
    runs.read_lane_goal("trim-tests", 1600.5, at(3)).unwrap();
    start_member(&mut store, &os, run.id, (lane.seat, 1), 4);
    let shown = status(&mut store, &os, at(6), None, &NO_SCOPES, None).unwrap();
    assert_eq!(shown.lanes.len(), 1, "it is not one of the run's lanes");
    let text = crate::output::Render::human(&shown);
    let time = |second| {
        at(second)
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("%Y-%m-%d %H:%M")
            .to_string()
    };
    for line in [
        format!(
            "lanes for one goal:\n  trim-tests ({}), only slow: running",
            lane.holder
        ),
        String::from("    goal: tests under 1475 seconds\n"),
        String::from("    started by overseer-1 at "),
        format!("    first reading 1912 at {}", time(1)),
        String::from(", latest 1600.5 at "),
    ] {
        assert!(text.contains(&line), "{line:?} in\n{text}");
    }
    let json = serde_json::to_value(&shown).unwrap();
    let goal_lane = &json["goal_lanes"][0];
    for (field, value) in [
        ("/name", serde_json::json!("trim-tests")),
        ("/state", serde_json::json!("working")),
        ("/running", serde_json::json!(true)),
        ("/goal/text", serde_json::json!("tests under 1475 seconds")),
        ("/goal/why", serde_json::json!("slow checks")),
        ("/first_reading/value", serde_json::json!(1912.0)),
        ("/latest_reading/value", serde_json::json!(1600.5)),
    ] {
        assert_eq!(
            goal_lane.pointer(field),
            Some(&value),
            "{field}: {goal_lane}"
        );
    }

    let operator = tracker::Acting::new(tracker::OWNER_ACTOR, "new budget").unwrap();
    let mut runs = Runs::new(&mut store).acting(&operator);
    let second = tracker::NewGoalLane {
        name: "trim-build",
        label: "build",
        goal: "build under 5 minutes",
        reading: None,
        kind: None,
    };
    runs.start_goal_lane(&second, at(7)).unwrap();
    runs.set_lane_goal(
        second.name,
        &tracker::NewGoal {
            text: "build under 4 minutes",
            same_number: true,
            reading: None,
        },
        at(8),
    )
    .unwrap();
    let shown = status(&mut store, &os, at(9), None, &NO_SCOPES, None).unwrap();
    let text = crate::output::Render::human(&shown);
    assert!(
        text.contains(&format!(
            "started by the operator at {}, goal set by the operator at {} because new budget",
            crate::up::local_time(at(7)),
            crate::up::local_time(at(8))
        )),
        "{text}"
    );
    let json = serde_json::to_value(&shown).unwrap();
    let goal_lane = json["goal_lanes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|lane| lane["name"] == second.name)
        .unwrap();
    assert_eq!(goal_lane["started_by"], "owner");
    assert_eq!(goal_lane["goal"]["set_by"], "owner");
}

const FIRST_KIND: &str = "issues";

fn with_looks(store: &mut Store, second: i64, cap: u32) -> super::Status {
    let mut shown = running_lanes(store, second);
    shown.with_looks(store, FIRST_KIND, cap).unwrap();
    shown
}

fn the_last_look_failed(store: &Store, signed_out_of: Option<&str>, since: i64, last: i64) {
    let failed = lane::FailedLook {
        since: at(since),
        at: at(last),
        in_a_row: 3,
        why: String::from("gh api failed with exit code 4:\nno sign-in"),
        signed_out_of: signed_out_of.map(String::from),
    };
    std::fs::write(
        store.state_dir().join(lane::LOOKS_FILE),
        json!({ "failed": { FIRST_KIND: failed } }).to_string(),
    )
    .unwrap();
}

#[test]
fn status_names_a_failed_look_its_error_and_the_sign_in_to_restore_until_a_look_succeeds() {
    let db = Db::new();
    let mut store = db.store();
    add(&mut store, "Repair parser", &[], 0);
    up_with_lanes(&mut store, 2, 1);
    the_last_look_failed(&store, Some("git.example.test"), 20, 650);
    let shown = with_looks(&mut store, 661, 8);
    let since = super::clock_time(at(20));
    let text = crate::output::Render::human(&shown);
    for said in [
        String::from("the last look for work of kind issues failed at"),
        format!(
            "3 failures in a row since {since}) and leaves lane-1, lane-2 idle: gh api failed with exit code 4: no sign-in"
        ),
        format!("idle: its looks for work fail since {since}: gh api failed"),
        format!("waits on the operator:\n  since {since}, gh has no sign-in for git.example.test"),
        String::from("gh auth login --hostname git.example.test"),
    ] {
        assert!(text.contains(&said), "{said:?} in\n{text}");
    }
    assert!(!text.contains("at its next look"), "{text}");
    assert!(reason_of(&shown, "idle_with_work").contains("exit code 4: no sign-in"));
    assert_eq!(
        shown
            .faults
            .iter()
            .find(|fault| fault.key == "sign_in:github")
            .map(|fault| fault.since),
        Some(at(20))
    );

    the_last_look_failed(&store, None, 20, 655);
    let without = with_looks(&mut store, 661, 8);
    assert!(without.needs_the_owner.github_sign_in.is_none());
    assert!(reason_of(&without, "idle_with_work").contains("no sign-in"));

    std::fs::write(store.state_dir().join(lane::LOOKS_FILE), "{\"failed\":{}}").unwrap();
    let cleared = with_looks(&mut store, 661, 8);
    let text = crate::output::Render::human(&cleared);
    assert!(text.contains("nothing waits on the operator"), "{text}");
    assert!(text.contains("a lane takes one at its next look"), "{text}");
    assert!(cleared.failed_looks.is_empty());
    assert!(!reason_of(&cleared, "idle_with_work").contains("look"));
}

#[test]
fn a_failed_look_names_only_the_lanes_it_keeps_idle_and_is_shown_when_there_is_none() {
    let db = Db::new();
    let mut store = db.store();
    up_with_lanes(&mut store, 3, 1);
    claimed(&mut store, "Repair parser", 2);
    add(&mut store, "Repair printer", &[], 3);
    the_last_look_failed(&store, Some("github.com"), 20, 650);
    let mut shown = running_lanes(&mut store, 661);
    shown.lanes[2].running = false;
    shown.with_looks(&mut store, FIRST_KIND, 8).unwrap();
    assert!(shown.lanes[0].unit.is_some());
    assert_eq!(shown.failed_looks[0].lanes, ["lane-2"]);
    let text = crate::output::Render::human(&shown);
    assert!(text.contains(") and leaves lane-2 idle: gh api"), "{text}");
    let reason = reason_of(&shown, "idle_with_work");
    assert!(reason.contains("which leaves lane-2 idle"), "{reason}");

    shown.lanes[1].running = false;
    shown.with_looks(&mut store, FIRST_KIND, 8).unwrap();
    assert!(shown.failed_looks[0].lanes.is_empty());
    assert!(shown.needs_the_owner.github_sign_in.is_some());
    let text = crate::output::Render::human(&shown);
    assert!(text.contains("kind issues failed at"), "{text}");
    assert!(!text.contains("and leaves"), "{text}");
    assert!(text.contains("gh auth login --hostname github.com"));
}

#[test]
fn a_failed_look_of_an_earlier_run_or_of_a_kind_no_lane_has_is_not_shown() {
    let db = Db::new();
    let mut store = db.store();
    the_last_look_failed(&store, Some("github.com"), 20, 30);
    assert!(with_looks(&mut store, 40, 8).failed_looks.is_empty());
    up_with_lanes(&mut store, 1, 50);
    assert!(with_looks(&mut store, 60, 8).failed_looks.is_empty());
    the_last_look_failed(&store, Some("github.com"), 20, 55);
    let mut shown = with_looks(&mut store, 60, 8);
    assert_eq!(shown.failed_looks.len(), 1);
    shown.with_looks(&mut store, "another", 8).unwrap();
    assert!(shown.failed_looks.is_empty());
    assert!(shown.needs_the_owner.github_sign_in.is_none());
}

fn set_queue_cap(store: &mut Store, cap: u32, second: i64) {
    let up = Up {
        queue_cap: tracker::NewQueueCap::Runs(cap.try_into().unwrap()),
        ..Up::default()
    };
    Runs::new(store).up(&up, at(second)).unwrap();
}

#[test]
fn status_says_how_many_pull_requests_and_candidates_hold_the_lanes_at_the_cap() {
    let db = Db::new();
    let mut store = db.store();
    up_with_lanes(&mut store, 2, 0);
    passes_and_waits(&mut store, "open a pull request", "merged", 1);
    ready_to_land(&mut store, "hand over a candidate", None, 10);
    add(&mut store, "Repair parser", &[], 11);
    let full = with_looks(&mut store, 700, 2);
    let held = "held by 1 open pull request and 1 candidate for the lander";
    let text = crate::output::Render::human(&full);
    assert!(
        text.contains(&format!(
            "no lane takes new work: the landing queue is full at the factory's cap of 2, {held}"
        )),
        "{text}"
    );
    assert!(full.lanes[0].idle.as_ref().unwrap().contains(held));
    assert!(!text.contains("at its next look"), "{text}");
    assert!(reason_of(&full, "idle_with_work").contains(held));
    let json = serde_json::to_value(&full).unwrap();
    assert_eq!(json["landing_queue_full"]["open_pull_requests"], 1);
    assert_eq!(json["landing_queue_full"]["lander_candidates"], 1);
    assert_eq!(json["landing_queue_full"]["on_the_owner"], json!([]));
    assert!(!text.contains("waits on you"), "{text}");
    assert_eq!(json["landing_queue_full"]["cap"], 2);
    assert_eq!(json["landing_queue_full"]["cap_is_the_runs"], false);

    set_queue_cap(&mut store, 1, 12);
    let lowered = with_looks(&mut store, 700, 3);
    let text = crate::output::Render::human(&lowered);
    assert!(
        text.contains(&format!("the run's cap of 1, {held}")),
        "{text}"
    );
    assert!(
        text.contains("claiming nothing new while 1 wait to land"),
        "{text}"
    );
    let json = serde_json::to_value(&lowered).unwrap();
    assert_eq!(json["landing_queue_full"]["cap_is_the_runs"], true);
    assert_eq!(json["run"]["queue_cap"], 1);

    set_queue_cap(&mut store, 3, 13);
    let room = with_looks(&mut store, 700, 2);
    assert!(room.landing_queue_full.is_none());
    assert!(
        room.lanes[0]
            .idle
            .as_ref()
            .unwrap()
            .contains("a lane takes one at its next look")
    );
}

#[test]
fn the_reviewers_and_the_person_asked_for_an_answer_are_grouped_apart_from_your_work() {
    use crate::output::Render;
    use crate::status::{Page, Shows};

    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let probe = lane::OWNER_PR_PROBE;
    passes_and_waits(&mut store, "Change parser", probe, 1);
    let question = Tracker::new(&mut store)
        .add_question(
            &NewQuestion {
                title: "Which grammar?",
                ..NewQuestion::default()
            },
            at(2),
        )
        .unwrap();
    tracker::record_question_recipient(&mut store, question.id, "reviewer", "operator", at(2))
        .unwrap();
    let needs_review = |you| tracker::Probing::WaitsFor {
        action: tracker::RequestedAction::Review,
        why: String::from("pull request #7 needs a review"),
        people: if you {
            vec![String::from("operator"), String::from("reviewer")]
        } else {
            vec![String::from("reviewer"), String::from("team")]
        },
        you,
    };
    github_answers(&mut store, probe, needs_review(false), 2);
    let others = running_lanes(&mut store, 7202);
    let text = others.human();
    let (yours, theirs) = text.split_once("waits on others:\n").unwrap();
    assert!(
        !yours.contains("Which grammar?") && !yours.contains("Change parser"),
        "{text}"
    );
    let (reviewer, team) = theirs.split_once("  team:\n").unwrap();
    assert!(
        reviewer.contains("  reviewer:\n") && reviewer.contains("Which grammar?"),
        "{text}"
    );
    assert!(
        reviewer.contains("Change parser") && reviewer.contains("2 h 0 min"),
        "{text}"
    );
    assert!(team.contains("Change parser"), "{text}");
    let idle = others.lanes[0].idle.as_ref().unwrap();
    assert!(
        idle.contains("waits on others") && idle.contains("reviewer"),
        "{idle}"
    );
    let json = serde_json::to_value(&others).unwrap();
    assert_eq!(json["needs_the_owner"]["questions"], json!([]));
    assert_eq!(
        json["waits"]["questions_for_others"][0]["asked_of"],
        "reviewer"
    );
    let wait = &json["waits"]["waiting"][0];
    assert_eq!(wait["only_the_owner_moves"], false);
    assert_eq!(wait["people"], json!(["reviewer", "team"]));
    let html = Page::of(
        "toy",
        &others,
        &mut store,
        Shows::Everything,
        jiff::tz::TimeZone::UTC,
    )
    .unwrap()
    .html();
    let (yours, theirs) = html.split_once("Waits for others").unwrap();
    assert!(
        !yours.contains("Change parser") && theirs.contains("Change parser"),
        "{html}"
    );

    github_answers(&mut store, probe, needs_review(true), 7203);
    let yours = running_lanes(&mut store, 7204);
    let text = yours.human();
    let (mine, others) = text.split_once("waits on others:\n").unwrap();
    assert!(
        mine.contains("waits on you:\n") && mine.contains("Change parser"),
        "{text}"
    );
    assert!(
        others.contains("Which grammar?") && !others.contains("Change parser"),
        "{text}"
    );
    let json = serde_json::to_value(&yours).unwrap();
    assert_eq!(json["waits"]["waiting"][0]["only_the_owner_moves"], true);
}

#[test]
fn each_reviewer_has_the_age_of_their_own_request() {
    use crate::output::Render;

    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let probe = lane::OWNER_PR_PROBE;
    passes_and_waits(&mut store, "Change parser", probe, 1);
    let review = |names: &[&str]| tracker::Probing::WaitsFor {
        action: tracker::RequestedAction::Review,
        why: String::from("review required"),
        people: names.iter().map(|name| (*name).to_owned()).collect(),
        you: false,
    };
    github_answers(&mut store, probe, review(&["ada"]), 2);
    github_answers(&mut store, probe, review(&["ada", "bo"]), 7202);
    let shown = running_lanes(&mut store, 7203);
    let text = shown.human();
    let (_, others) = text.split_once("  ada:\n").unwrap();
    let (first, second) = others.split_once("  bo:\n").unwrap();
    assert!(
        first.contains("2 h 0 min") && second.contains("under a minute"),
        "{text}"
    );
}

#[test]
fn a_stuck_unit_and_a_colleagues_question_have_different_movers() {
    use crate::output::Render;
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let child = stick(&mut store, "Check grammar", 1);
    let question = ask(&mut store, "grammar", "Which grammar?", 2);
    let id = Tracker::new(&mut store).questions().unwrap()[0].id;
    tracker::record_question_recipient(&mut store, id, "ada", "operator", at(3)).unwrap();
    wait_in_session(
        &mut store,
        "Change parser",
        vec![On::Unit(child), question],
        4,
    );
    let shown = running_lanes(&mut store, 5);
    let idle = shown.lanes[0].idle.as_ref().unwrap();
    let (mine, others) = idle.split_once("waits on others").unwrap();
    assert!(
        mine.contains("waits on you")
            && mine.contains("is stuck")
            && !mine.contains("ada")
            && others.contains("ada"),
        "{idle}"
    );
    let text = shown.human();
    let (mine, others) = text.split_once("waits on others:\n").unwrap();
    assert!(
        !mine.contains("ada")
            && mine.contains("is stuck")
            && others.contains("  ada:")
            && others.contains("Which grammar?"),
        "{text}"
    );
}

#[test]
fn idle_status_names_the_colleague_whose_answer_the_queue_needs() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let question = ask(&mut store, "release", "Publish now?", 1);
    let id = Tracker::new(&mut store).questions().unwrap()[0].id;
    tracker::record_question_recipient(&mut store, id, "reviewer", "operator", at(2)).unwrap();
    add(&mut store, "Publish", &[question], 3);
    let shown = running_lanes(&mut store, 4);
    let idle = shown.lanes[0].idle.as_ref().unwrap();
    assert!(
        idle.contains("q:release waits on others (reviewer)") && !idle.contains("waits on you"),
        "{idle}"
    );
}

#[test]
fn a_pull_request_without_a_permission_answer_is_neither_yours_nor_someone_elses() {
    let db = Db::new();
    let mut store = db.store();
    up(&mut store, 0);
    let (unit, _) = passes_and_waits(&mut store, "open a pull request", lane::OWNER_PR_PROBE, 1);
    let wait = Tracker::new(&mut store)
        .claim("lane", TTL, at(2))
        .unwrap()
        .unwrap_err();
    assert!(
        !wait.waits_on_others() && !wait.only_the_owner_ends_it(),
        "{wait}"
    );
    let unknown = "who can move it is not yet known";
    assert!(wait.to_string().contains(unknown), "{wait}");
    add(&mut store, "Repair parser", &[], 3);
    let probe = tracker::Probe::new(lane::OWNER_PR_PROBE, SignedDuration::ZERO, |_| {
        Err::<tracker::Probing, _>(String::from("cannot read permission"))
    });
    tracker::Probes::new(&mut store)
        .run_due(&[probe], &|| at(4))
        .unwrap();
    let full = with_looks(&mut store, 5, 1);
    let idle = full.lanes[0].idle.as_ref().unwrap();
    assert!(
        idle.contains(unknown) && idle.contains(&format!("unit {unit}")),
        "{idle}"
    );
    assert!(
        !idle.contains("waits on others") && !idle.contains("waits on you"),
        "{idle}"
    );
    let text = crate::output::Render::human(&full);
    assert!(
        text.contains(unknown) && !text.contains("waits on others"),
        "{text}"
    );
    let json = serde_json::to_value(&full).unwrap();
    let queue = &json["landing_queue_full"];
    assert_eq!(queue["on_the_owner"], json!([]));
    assert!(queue.get("on_others").is_none(), "{queue}");
    assert!(
        queue["unconfirmed"][0].as_str().unwrap().contains(unknown),
        "{queue}"
    );
}

#[test]
fn status_says_when_the_full_landing_queue_waits_on_you() {
    let db = Db::new();
    let mut store = db.store();
    up_with_lanes(&mut store, 2, 0);
    let (asks, _) = passes_and_waits(&mut store, "open a pull request", lane::OWNER_PR_PROBE, 1);
    github_answers(
        &mut store,
        lane::OWNER_PR_PROBE,
        tracker::Probing::WaitsFor {
            action: tracker::RequestedAction::Merge,
            why: String::from("pull request #7 needs a merge"),
            people: vec![String::from("anyone who may merge")],
            you: true,
        },
        2,
    );
    add(&mut store, "Repair parser", &[], 11);
    let said = "held by 1 open pull request, and waits on you";
    let waits = format!("unit {asks}: ");

    let full = with_looks(&mut store, 700, 1);
    let idle = full.lanes[0].idle.as_ref().unwrap();
    assert!(idle.contains(said) && idle.contains(&waits), "{idle}");
    let text = crate::output::Render::human(&full);
    assert!(
        text.contains(&format!(
            "no lane takes new work: the landing queue is full at the factory's cap of 1, {said}: {waits}"
        )),
        "{text}"
    );
    assert!(!text.contains("at its next look"), "{text}");
    let json = serde_json::to_value(&full).unwrap();
    let on_the_owner = json["landing_queue_full"]["on_the_owner"]
        .as_array()
        .unwrap();
    assert_eq!(on_the_owner.len(), 1, "{json}");
    assert!(on_the_owner[0].as_str().unwrap().starts_with(&waits));
    assert!(
        text.contains("waits on you (anyone who may merge)"),
        "Point the operator to someone who may merge for the project: {text}"
    );
}

const THREADS: usize = 24;

fn load_is(os: &test_services::Scripted, load: f64) {
    os.set_cores(os::Cores::Known {
        count: THREADS,
        load_one_minute: load,
    });
}

fn overload_told(status: &super::Status) -> Option<&super::Fault> {
    status
        .faults
        .iter()
        .find(|fault| fault.key == "machine_overloaded")
}

fn looks_each_minute(
    db: &Db,
    os: &test_services::Scripted,
    minutes: std::ops::RangeInclusive<i64>,
) -> Vec<i64> {
    let mut store = db.store();
    let run = Runs::new(&mut store).open_run().unwrap().unwrap().id;
    let last = *minutes.end();
    let overloaded: Vec<i64> = minutes
        .filter(|minute| {
            let second = u64::try_from(minute * 60).unwrap();
            os.set_cpu_used_by_all(std::time::Duration::from_secs(second * 24));
            keeper_keeps(&mut store, db, os, None, minute * 60);
            tracker::overload(store.sql().unwrap(), run)
                .unwrap()
                .is_some()
        })
        .collect();
    let shown = status(&mut store, os, at(last * 60), None, &NO_SCOPES, None).unwrap();
    assert_eq!(
        overload_told(&shown).is_some(),
        overloaded.last() == Some(&last),
        "status tells what the keeper keeps"
    );
    overloaded
}

fn times_overloaded(store: &Store) -> i64 {
    store
        .sql()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM transition WHERE machine = 'overload_watch' AND event = 'overload'",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

fn runs_with_tag(
    store: &mut Store,
    os: &test_services::Scripted,
    tag: String,
    from: i64,
) -> jobs::Job {
    let output = tempfile::tempdir().unwrap();
    let mut request = job_request("work", "/", output.path());
    request.tag = Some(tag);
    jobs::Jobs::new(store, os)
        .launch(&request, "lane", at(from))
        .unwrap()
}

#[test]
fn an_hour_far_above_the_threads_is_told_once_with_what_used_them_until_half_an_hour_below_them() {
    let db = Db::new();
    let mut store = db.store();
    let os = members_that_keep_running();
    up(&mut store, 0);
    let (unit, attempt) = claimed(&mut store, "Repair parser", 0);
    step(&store, (unit, attempt), lane::BUILD_STEP, "{}", 0);
    begin_step(&store, (unit, attempt), lane::CHECK_STEP, "{}", 0);
    let hours = |hours: f64| std::time::Duration::from_secs_f64(hours * 3600.0);
    let merge = lane::stack_gate_job_tag(None, "abc", at(-1800));
    let merge = runs_with_tag(&mut store, &os, merge, -1800);
    let build = runs_with_tag(&mut store, &os, format!("t{unit}.a{attempt}.s0"), 0);
    let check = runs_with_tag(&mut store, &os, format!("t{unit}.a{attempt}.s1"), 0);
    let own_run = lane::CheckRunTag::of_check(unit, attempt, 1, 0) + "1";
    let own_run = runs_with_tag(&mut store, &os, own_run, 0);
    let session_build = format!("t{unit}.a{attempt}.e1.kabc.r1");
    let session_build = runs_with_tag(&mut store, &os, session_build, 0);
    os.set_cpu_used(&build.name, hours(7.2));
    os.set_cpu_used(&check.name, hours(4.8));
    os.set_cpu_used(&own_run.name, hours(2.4));
    os.set_cpu_used(&session_build.name, hours(3.6));
    os.set(
        &merge.name,
        os::Observed::Ended(os::End {
            how: os::How::Exited { code: 0 },
            ended_at: Some(at(1800)),
            memory_peak: None,
            cpu_ns: Some(u64::try_from(hours(4.8).as_nanos()).unwrap()),
            timed_out: false,
            asleep: None,
        }),
    );
    jobs::Jobs::new(&mut store, &os)
        .observe(merge.id, at(1800))
        .unwrap();

    load_is(&os, 100.0);
    assert_eq!(looks_each_minute(&db, &os, 0..=59), [0; 0]);
    for member in jobs::Jobs::new(&mut store, &os).list(None).unwrap() {
        if member.tag.is_some_and(|tag| tag.starts_with("run")) {
            os.set_cpu_used(&member.name, std::time::Duration::ZERO);
        }
    }
    assert_eq!(looks_each_minute(&db, &os, 60..=60), [60]);
    let shown = keeper_looks(&db, &os, 3601);
    let told = overload_told(&shown).unwrap();
    assert_eq!(told.since, at(0));
    assert_eq!(
        told.reason,
        "This machine's load has been above 1.5 times its 24 threads for an hour, 100.0 on average. Of the processor time used in that hour: lanes' checks 50%, sessions' jobs 25%, work outside this factory 15%, the merge check 10%. Take lanes away (`resize`) or give checks fewer slots (`machine set slots.NAME NUMBER`): more work at once only makes each check slower."
    );

    assert_eq!(looks_each_minute(&db, &os, 61..=70).len(), 10);
    load_is(&os, 30.0);
    assert_eq!(
        looks_each_minute(&db, &os, 71..=110).len(),
        40,
        "a load between the threads and the limit clears nothing"
    );
    load_is(&os, 20.0);
    assert_eq!(
        looks_each_minute(&db, &os, 111..=145),
        (111..=140).collect::<Vec<_>>()
    );
    assert_eq!(times_overloaded(&store), 1);

    load_is(&os, 100.0);
    assert_eq!(looks_each_minute(&db, &os, 146..=206), [206]);
    assert_eq!(times_overloaded(&store), 2);
}

#[test]
fn a_short_peak_a_break_in_the_hour_or_an_unread_load_is_no_overload() {
    let db = Db::new();
    let mut store = db.store();
    let os = members_that_keep_running();
    up(&mut store, 0);
    load_is(&os, 100.0);
    assert_eq!(looks_each_minute(&db, &os, 0..=50), [0; 0]);
    load_is(&os, 36.0);
    assert_eq!(looks_each_minute(&db, &os, 51..=51), [0; 0]);
    load_is(&os, 100.0);
    assert_eq!(
        looks_each_minute(&db, &os, 52..=100),
        [0; 0],
        "a load at the limit is not above it and starts the hour again"
    );
    assert_eq!(
        looks_each_minute(&db, &os, 110..=165),
        [0; 0],
        "nobody read the load for ten minutes"
    );
    os.set_cores(os::Cores::Unknown {
        why: String::from("no load here"),
    });
    assert_eq!(looks_each_minute(&db, &os, 166..=240), [0; 0]);
    assert_eq!(times_overloaded(&store), 0);
}

#[test]
fn status_says_until_when_a_run_outside_its_hours_claims_nothing_and_reports_no_idle_lane_for_it() {
    let db = Db::new();
    let mut store = db.store();
    add(&mut store, "Repair parser", &[], 0);
    let clock_time = |second| {
        at(second)
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("%H:%M")
            .to_string()
    };
    let hours = format!("{}-{}", clock_time(7200), clock_time(36000));
    Runs::new(&mut store)
        .up(
            &Up {
                lanes: Some(3),
                hours: tracker::ClaimHours::Within(hours.parse().unwrap()),
                ..Up::default()
            },
            at(1),
        )
        .unwrap();
    let shown = with_all_work_listed(&mut store, &[], 5000);
    assert_eq!(shown.faults, []);
    let text = crate::output::Render::human(&shown);
    let opens = crate::up::local_time(at(7200));
    for part in [
        format!("claiming only in the hours {hours}"),
        format!("  its lanes claim nothing new until {opens}, when the hours {hours} begin"),
        format!("idle: its lanes claim nothing new until {opens}"),
    ] {
        assert!(text.contains(&part), "{part}: {text}");
    }
    assert_eq!(
        serde_json::to_value(&shown).unwrap()["outside_hours"],
        json!({"hours": hours, "until": at(7200)})
    );
    let keys = |store: &mut Store, second: i64| -> Vec<String> {
        let shown = with_all_work_listed(store, &[], second);
        assert_eq!(shown.outside_hours, None);
        shown.faults.into_iter().map(|fault| fault.key).collect()
    };
    assert!(
        !keys(&mut store, 7201).contains(&String::from("idle_with_work")),
        "a lane outside its hours until a second ago is not one that sat idle since the run began"
    );
    assert!(keys(&mut store, 7900).contains(&String::from("idle_with_work")));
}

#[test]
fn a_question_that_takes_its_default_by_itself_says_so_and_after_how_long() {
    let db = Db::new();
    let store = &mut db.store();
    up(store, 0);
    let options = ["green", "red"].map(|key| tracker::QuestionOption {
        key: key.to_owned(),
        label: key.to_uppercase(),
        changes: format!("the shed is {key}"),
    });
    let mut tracker = Tracker::new(store);
    let question = NewQuestion {
        title: "Which colour?",
        options: &options,
        default: Some("green"),
        default_after: Some(SignedDuration::from_hours(2)),
        ..NewQuestion::default()
    };
    tracker.add_question(&question, at(0)).unwrap();
    tracker
        .count_towards_defaults(SignedDuration::from_mins(30), at(1800))
        .unwrap();
    let shown = running_lanes(store, 1800);
    let text = crate::output::Render::human(&shown);
    assert!(
        text.contains(
            " and takes its default green if nobody answers for another 1h 30m of an open run; "
        ),
        "{text}"
    );
    let asked = serde_json::to_value(&shown.needs_the_owner.questions[0]).unwrap();
    assert_eq!(asked["takes_default"]["key"], "green");
}
