#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

use rusqlite::params;
use serde_json::{Value, json};
use store::Store;
use support::{World, git};
use tracker::{Claim, HandOff, LanderTakes, NewUnit, On, Outside, Resume, Tracker, UnitId};
use wf::{SignedDuration, Timestamp, UnitState};

const REPO: &str = "acme/paper";
const TRIES_ON_A_BUSY_MACHINE: usize = 20;
const LEASE: SignedDuration = SignedDuration::from_hours(2);
const PERSON: &str = "a-person";
const BRANCH: &str = "wf/github-acme-paper-812";

static HOLDS_THE_DIGEST_OF_THE_FACTORY: LazyLock<PathBuf> = LazyLock::new(|| {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join("issue_news_cache");
    let world = World::new();
    let made = support::wfactory(&world.at(""))
        .args(["job", "sweep"])
        .current_dir(world.repo())
        .env("WF_STATE_DIR", world.at("state"))
        .env("XDG_CACHE_HOME", &cache)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    cache
});

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + 60 * minute).unwrap()
}

fn world() -> World {
    let world = World::new();
    let origin = format!("git@github.com:{REPO}.git");
    git(&world.repo(), &["remote", "set-url", "origin", &origin]);
    world
}

fn store(world: &World) -> Store {
    Store::open(&world.at("state/state.db"), uuid::Uuid::from_u128(1)).unwrap()
}

fn key(number: u64) -> String {
    format!("github:{REPO}#{number}")
}

fn claimed(store: &mut Store, number: u64, holder: &str, minute: i64) -> Claim {
    let issue = Outside::new(&key(number), "Fold the map", "issue");
    Tracker::new(store)
        .claim_outside(holder, LEASE, at(minute), &[issue])
        .unwrap()
        .unwrap()
}

fn queued(store: &mut Store, number: u64) -> UnitId {
    Tracker::new(store)
        .ensure_outside(
            &key(number),
            &NewUnit {
                title: "Fold the map",
                kind: "issue",
                ..NewUnit::default()
            },
            at(0),
        )
        .unwrap()
        .id()
}

fn hook(world: &World, state: &Path) -> Command {
    let mut hook = support::wfactory(&world.at(""));
    let path = std::env::var("PATH").unwrap();
    hook.args(["hook", "claude-code"])
        .current_dir(world.repo())
        .env("WF_STATE_DIR", state)
        .env("XDG_CACHE_HOME", &*HOLDS_THE_DIGEST_OF_THE_FACTORY)
        .env("PATH", format!("{}:{path}", world.at("bin").display()))
        .env("TZ", "UTC")
        .env_remove("T3CODE_THREAD_ID")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hook
}

fn answer(mut hook: Command, session: &str, prompt: &str) -> Vec<String> {
    let input = json!({
        "session_id": session,
        "cwd": "/repo",
        "hook_event_name": "UserPromptSubmit",
        "prompt": prompt,
    });
    let mut child = hook.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.to_string().as_bytes()).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    for unwanted in ["WARN", "ERROR", "error:", "zebra"] {
        assert!(!stderr.contains(unwanted), "{unwanted}: {stderr}");
    }
    if output.stdout.is_empty() {
        return Vec::new();
    }
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(reply["decision"].is_null(), "{reply}");
    let said = &reply["hookSpecificOutput"]["additionalContext"];
    said.as_str().unwrap().lines().map(str::to_owned).collect()
}

fn told(world: &World, session: &str, prompt: &str) -> Vec<String> {
    answer(hook(world, &world.at("state")), session, prompt)
}

fn logged(world: &World) -> String {
    logged_in(world, &world.at("state"))
}

fn logged_in(world: &World, state: &Path) -> String {
    let output = support::wfactory(&world.at(""))
        .args(["log", "--json"])
        .current_dir(world.repo())
        .env("WF_STATE_DIR", state)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn an_issue_a_lane_holds_brings_one_line_with_its_unit_since_when_and_its_branch_once_a_session() {
    let world = world();
    let unit = claimed(&mut store(&world), 812, "lane-3", 0).unit.id;
    let expected = format!(
        "Issue #812: lane 3 has worked on it since 2027-01-15 08:00 (unit {unit}, branch {BRANCH})."
    );

    let prompt = "Have a look at #812, whose zebra is loose. Is #812 easy?";
    assert_eq!(told(&world, PERSON, prompt), [expected.as_str()]);
    assert_eq!(told(&world, PERSON, "And #812 now?"), [""; 0]);
    let link = format!("Start https://github.com/{REPO}/issues/812 please");
    assert_eq!(told(&world, "another", &link), [expected.as_str()]);

    assert!(
        !world.at("calls").exists(),
        "a prompt asks GitHub nothing, and here gh or cargo was run: {:?}",
        std::fs::read_to_string(world.at("calls"))
    );
    let log = logged(&world);
    assert!(log.contains("issue_news.told"), "{log}");
    assert!(!log.contains("zebra"), "the prompt is in the log: {log}");
}

#[test]
fn an_issue_with_no_unit_or_one_only_queued_set_aside_or_of_another_kind_brings_nothing() {
    let world = world();
    let mut store = store(&world);
    queued(&mut store, 7);
    let parked = queued(&mut store, 8);
    Tracker::new(&mut store)
        .park(parked, "not now", at(1))
        .unwrap();
    let other = Outside::new(&key(9), "Fold the map", "chore");
    Tracker::new(&mut store)
        .claim_outside("lane-1", LEASE, at(1), &[other])
        .unwrap()
        .unwrap();
    assert_eq!(
        told(&world, PERSON, "Do #7, #8, #9 and #10"),
        [""; 0],
        "none of them is news"
    );
}

#[test]
fn a_number_a_log_a_code_block_or_another_repository_holds_brings_nothing_though_a_lane_has_it() {
    let world = world();
    claimed(&mut store(&world), 812, "lane-3", 0);
    for prompt in [
        "Why?\n\n```\nfold #812\n```",
        "Why?\n2026-01-02T03:04:05Z ERROR cannot fold #812",
        "See https://github.com/acme/pens/issues/812",
        "See [#812](https://github.com/acme/pens/issues/812) or acme/pens#812",
    ] {
        assert_eq!(told(&world, PERSON, prompt), [""; 0], "{prompt:?}");
    }
    assert_eq!(told(&world, PERSON, "See #812").len(), 1);
}

#[test]
fn a_session_hears_of_an_issue_again_each_time_its_unit_changed_state() {
    let world = world();
    let mut store = store(&world);
    let first = claimed(&mut store, 812, "lane-3", 0);
    let unit = first.unit.id;
    let hears = |said: &str| {
        let line = format!("Issue #812: {said} (unit {unit}, branch {BRANCH}).");
        assert_eq!(told(&world, PERSON, "How is #812?"), [line.as_str()]);
        assert_eq!(told(&world, PERSON, "How is #812?"), [""; 0], "{said}");
    };
    hears("lane 3 has worked on it since 2027-01-15 08:00");

    Tracker::new(&mut store)
        .release(unit, first.attempt, "try again", at(1))
        .unwrap();
    assert_eq!(told(&world, PERSON, "How is #812?"), [""; 0], "queued");
    let claim = claimed(&mut store, 812, "lane-4", 2);
    hears("lane 4 has worked on it since 2027-01-15 08:02");

    let handed = HandOff {
        commit: String::from("c1"),
        base: String::from("b1"),
        checked: json!({"commit": "c1", "checks": []}),
        checks: json!([]),
        scope: None,
    };
    let (_, candidate) = Tracker::new(&mut store)
        .hand_off(unit, claim.attempt, &handed, at(5))
        .unwrap();
    hears("its change is ready and has waited to land since 2027-01-15 08:05");

    Tracker::new(&mut store)
        .take(at(6), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    hears("its change has been landing since 2027-01-15 08:06");

    Tracker::new(&mut store)
        .land(unit, candidate, "abc123", at(7))
        .unwrap();
    hears("landed at 2027-01-15 08:07");
}

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const MERGED: &str = "fedcba9876543210fedcba9876543210fedcba98";

fn begins(store: &Store, claim: &Claim, kind: &str, input: &Value, minute: i64) {
    store
        .sql()
        .unwrap()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             SELECT ?1, ?2, count(*), ?3, ?4, ?5 FROM effect WHERE unit = ?1 AND attempt = ?2",
            params![
                claim.unit.id.0,
                claim.attempt,
                kind,
                input.to_string(),
                at(minute).as_millisecond()
            ],
        )
        .unwrap();
}

fn ends(store: &Store, claim: &Claim, result: &Value, minute: i64) {
    let ended = store
        .sql()
        .unwrap()
        .execute(
            "UPDATE effect SET result = ?3, ended_at = ?4 WHERE unit = ?1 AND attempt = ?2 AND result IS NULL",
            params![
                claim.unit.id.0,
                claim.attempt,
                result.to_string(),
                at(minute).as_millisecond()
            ],
        )
        .unwrap();
    assert_eq!(ended, 1);
}

fn opens_its_pull_request(store: &Store, claim: &Claim, minute: i64) {
    begins(store, claim, tracker::PULL_REQUEST_STEP, &json!({}), minute);
    let opened = json!({"number": 1782, "url": "", "head": HEAD});
    ends(store, claim, &opened, minute);
}

fn waits_on(store: &mut Store, claim: &Claim, on: &On, minute: i64) {
    let input = json!({"on": [on], "wake_on_stalled": false});
    begins(store, claim, tracker::WAIT_STEP, &input, minute);
    Tracker::new(store)
        .suspend(
            claim.unit.id,
            claim.attempt,
            &format!("waits on {on}"),
            at(minute),
        )
        .unwrap();
}

fn pull_request_probe(claim: &Claim, name: &str, head: &str) -> On {
    On::Probe {
        name: name.to_owned(),
        arg: lane::pr_arg(1782, head, claim.unit.id, claim.attempt),
    }
}

fn github_says(store: &Store, on: &On, said: &Value, minute: i64) {
    let On::Probe { name, arg } = on else {
        panic!("{on} asks GitHub nothing");
    };
    store
        .sql()
        .unwrap()
        .execute(
            "INSERT INTO probe (name, arg, checked_at, met_at, detail) VALUES (?1, ?2, ?3, ?3, ?4)",
            params![name, arg, at(minute).as_millisecond(), said.to_string()],
        )
        .unwrap();
}

fn resumes(store: &mut Store, holder: &str, minute: i64) {
    let resumed = Tracker::new(store)
        .resume(holder, LEASE, at(minute))
        .unwrap();
    assert!(matches!(resumed, Resume::Resumed(_)), "{resumed:?}");
}

#[test]
fn a_unit_behind_its_open_pull_request_waits_to_land_until_it_is_sent_back_or_landed() {
    let world = world();
    let mut store = store(&world);
    let claim = claimed(&mut store, 812, "lane-3", 0);
    let unit = claim.unit.id;
    let line = |said: &str| format!("Issue #812: {said} (unit {unit}, branch {BRANCH}).");
    let is_silent = |why: &str| {
        assert_eq!(told(&world, PERSON, "How is #812?"), [""; 0], "{why}");
    };
    let hears = |said: &str| {
        assert_eq!(told(&world, PERSON, "How is #812?"), [line(said)]);
        is_silent(said);
    };
    hears("lane 3 has worked on it since 2027-01-15 08:00");

    opens_its_pull_request(&store, &claim, 10);
    let first = pull_request_probe(&claim, lane::STACK_LANDER_PR_PROBE, HEAD);
    waits_on(&mut store, &claim, &first, 11);
    hears(
        "its change is ready in pull request #1782 and has waited to land since 2027-01-15 08:10",
    );

    let moved = "1123456789abcdef0123456789abcdef01234567";
    let said = json!({"pr": "moved", "head": moved});
    github_says(&store, &first, &said, 12);
    resumes(&mut store, "lane-4", 13);
    is_silent("a lane looks at the moved head, and the change still waits to land");
    ends(&store, &claim, &json!({}), 13);
    is_silent("the lane has read the answer and not yet waited again");
    let second = pull_request_probe(&claim, lane::STACK_LANDER_PR_PROBE, moved);
    waits_on(&mut store, &claim, &second, 14);
    is_silent("it waits on the new head");

    github_says(&store, &second, &json!({"pr": "conflicts"}), 20);
    hears("its pull request #1782 was sent back and waits for a lane to fix it");
    resumes(&mut store, "lane-5", 21);
    hears("lane 5 has worked on it since 2027-01-15 08:21");
    ends(&store, &claim, &json!({}), 21);
    begins(
        &store,
        &claim,
        tracker::PULL_REQUEST_SYNC_STEP,
        &json!({}),
        22,
    );
    ends(&store, &claim, &json!({}), 22);
    is_silent("lane 5 fixes it");
    waits_on(&mut store, &claim, &On::Time(at(24)), 23);
    let paused = told(&world, PERSON, "How is #812?");
    assert!(
        paused.len() == 1 && paused[0].contains("work on it has been paused since"),
        "a fix that pauses does not wait to land: {paused:?}"
    );
    resumes(&mut store, "lane-5", 25);
    ends(&store, &claim, &json!({}), 25);

    begins(&store, &claim, lane::PULL_REQUEST_PUSH_STEP, &json!({}), 30);
    let fixed = "2123456789abcdef0123456789abcdef01234567";
    ends(&store, &claim, &json!({"pushed": "to", "head": fixed}), 30);
    let third = pull_request_probe(&claim, lane::STACK_LANDER_PR_PROBE, fixed);
    waits_on(&mut store, &claim, &third, 31);
    hears(
        "its change is ready in pull request #1782 and has waited to land since 2027-01-15 08:30",
    );

    let merged = json!({"pr": "merged", "commit": MERGED});
    github_says(&store, &third, &merged, 40);
    hears("its change landed with pull request #1782 as fedcba987654");
    resumes(&mut store, "lane-3", 41);
    ends(&store, &claim, &json!({}), 41);
    let landing = json!({"number": 1782, "commit": MERGED});
    begins(
        &store,
        &claim,
        tracker::PULL_REQUEST_LANDED_STEP,
        &landing,
        41,
    );
    is_silent("a lane records the landing");
    ends(&store, &claim, &json!({"commit": MERGED}), 42);
    Tracker::new(&mut store)
        .finish(unit, claim.attempt, "landed", at(43))
        .unwrap();
    hears("landed at 2027-01-15 08:43 as fedcba987654");
}

#[test]
fn a_unit_with_an_open_pull_request_that_pauses_on_something_else_is_told_as_paused() {
    let world = world();
    let mut store = store(&world);
    let claim = claimed(&mut store, 812, "lane-3", 0);
    opens_its_pull_request(&store, &claim, 10);
    waits_on(&mut store, &claim, &On::Time(at(60)), 11);
    let lines = told(&world, PERSON, "How is #812?");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with(
            "Issue #812: work on it has been paused since 2027-01-15 08:11: waits on "
        ),
        "{lines:?}"
    );
}

#[test]
fn whoever_merges_an_open_pull_request_it_waits_to_land_and_a_closed_one_does_not() {
    let world = world();
    let mut store = store(&world);
    for (number, probe) in [(812, lane::PR_PROBE), (7, lane::OWNER_PR_PROBE)] {
        let claim = claimed(&mut store, number, "lane-3", 0);
        opens_its_pull_request(&store, &claim, 10);
        let on = pull_request_probe(&claim, probe, HEAD);
        waits_on(&mut store, &claim, &on, 11);
        let prompt = format!("How is #{number}?");
        let open = told(&world, PERSON, &prompt);
        assert!(
            open.len() == 1 && open[0].contains("has waited to land since 2027-01-15 08:10"),
            "{probe}: {open:?}"
        );
        github_says(&store, &on, &json!({"pr": "closed", "comment": ""}), 12);
        let closed = told(&world, PERSON, &prompt);
        assert!(
            closed.len() == 1
                && closed[0].contains("its pull request #1782 was closed without landing"),
            "{probe}: {closed:?}"
        );
    }
}

#[test]
fn a_stuck_and_a_paused_unit_are_told_with_why() {
    let world = world();
    let mut store = store(&world);
    let stuck = claimed(&mut store, 7, "lane-1", 0);
    Tracker::new(&mut store)
        .escalate(stuck.unit.id, stuck.attempt, "the map\nis torn", at(1))
        .unwrap();
    let paused = claimed(&mut store, 812, "lane-3", 2);
    Tracker::new(&mut store)
        .suspend(paused.unit.id, paused.attempt, "waits on job 5", at(3))
        .unwrap();
    assert_eq!(
        told(&world, PERSON, "Compare #7 with #812"),
        [
            format!(
                "Issue #7: stuck since 2027-01-15 08:01: the map is torn (unit {}, branch wf/github-acme-paper-7).",
                stuck.unit.id
            ),
            format!(
                "Issue #812: work on it has been paused since 2027-01-15 08:03: waits on job 5 (unit {}, branch {BRANCH}).",
                paused.unit.id
            ),
        ]
    );
}

#[test]
fn a_session_is_told_of_a_unit_another_session_holds_and_never_of_its_own_or_in_a_lane() {
    let world = world();
    let mut store = store(&world);
    let unit = claimed(&mut store, 812, "claude-session-holding", 0).unit;
    assert_eq!(unit.state, UnitState::Claimed);
    let line = format!(
        "Issue #812: another session has held it since 2027-01-15 08:00 (unit {}, branch {BRANCH}).",
        unit.id
    );
    let state = world.at("state");
    assert_eq!(told(&world, "holding", "Go on with #812"), [""; 0]);
    let mut in_a_lane = hook(&world, &state);
    in_a_lane
        .env("WF_UNIT", "1")
        .env("WF_ATTEMPT", "1")
        .env("WF_EFFECT", "1");
    assert_eq!(answer(in_a_lane, PERSON, "Resolve #812"), [""; 0]);
    assert_eq!(told(&world, PERSON, "Start #812"), [line]);

    claimed(&mut store, 7, "t3-thread-holding", 1);
    let mut in_its_thread = hook(&world, &state);
    in_its_thread.env("T3CODE_THREAD_ID", "holding");
    assert_eq!(answer(in_its_thread, PERSON, "Go on with #7"), [""; 0]);
}

#[test]
fn a_prompt_in_a_recorded_session_opens_the_state_only_when_it_names_an_issue() {
    let world = world();
    let state = world.at("new");
    let recorded = state.join("opened-sessions");
    for _ in 0..TRIES_ON_A_BUSY_MACHINE {
        assert_eq!(answer(hook(&world, &state), PERSON, "Do #812"), [""; 0]);
        if recorded.exists() {
            break;
        }
    }
    let aside = world.at("aside");
    std::fs::rename(&recorded, &aside).unwrap();
    std::fs::remove_dir_all(&state).unwrap();
    std::fs::create_dir(&state).unwrap();
    std::fs::rename(&aside, &recorded).unwrap();

    let log = state.join("log.db");
    let quiet = answer(hook(&world, &state), PERSON, "Run `fold #812`");
    assert_eq!(quiet, [""; 0]);
    assert!(!log.exists(), "the hook opened the state to look");
    assert_eq!(answer(hook(&world, &state), PERSON, "Do #812"), [""; 0]);
    assert!(log.exists());
}

#[test]
fn a_first_prompt_in_a_new_state_directory_is_not_told_of_a_failure() {
    let world = world();
    for nth in 0..5 {
        let state = world.at(&format!("new-{nth}"));
        assert_eq!(answer(hook(&world, &state), PERSON, "Do #812"), [""; 0]);
        let failed = logged_in(&world, &state);
        assert!(!failed.contains("hook.failed"), "{failed}");
    }
}
