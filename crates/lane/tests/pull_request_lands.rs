#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/pull_requests.rs"]
mod pull_requests;
mod support;

use std::cell::Cell;

use jiff::SignedDuration;
use lane::{
    Between, Clock, Cx, Gh, MergedFiles, Merges, Mode, OWNER_PR_PROBE, Outcome, PR_PROBE, Repo,
    STACK_LANDER_PR_PROBE, Settled, Stop,
};
use machines::unit::State;
use pull_requests::{
    EVERY, FAILED_TEST, Lane, PASSED_TEST, RATE_LIMITED, add, answers_of_the_wait, landed_alone,
    landed_files, on_pull_request, owner_merges, pull_request, unit, waits_on,
};
use store::Store;
use support::fake_gh::FakeGh;
use support::{GREETING, Harness, SessionPlan, ask, claimed_at, greeting_checks, starts_of};
use tracker::{Tracker, Unit, UnitId};

const RUNNING_TEST: &str =
    r#"[{"__typename":"CheckRun","name":"test","status":"IN_PROGRESS","conclusion":""}]"#;

fn local_branch(harness: &Harness) -> String {
    let listed = std::process::Command::new("git")
        .args(["branch", "--list", &harness.store_branch(1)])
        .current_dir(&harness.root)
        .output()
        .unwrap();
    String::from_utf8(listed.stdout).unwrap().trim().to_owned()
}

fn landed_by_the_owner(method: &str) {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    let (settled, logs) = support::captured(|| lane.work(Mode::UntilEmpty));
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, id).state, State::Waiting);
    assert_eq!(gh.pull_requests().len(), 1);
    let pushed = gh.head_of(1);
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, OWNER_PR_PROBE, 1, &pushed)
    );
    let waiting = tracker::wait_of(&harness.sql(), id, harness.clock.now())
        .unwrap()
        .unwrap();
    let owner = waiting.only_the_operator_moves().unwrap();
    assert!(
        owner[0]
            .for_the_operator()
            .contains("waits on you (anyone who may merge)"),
        "{owner:?}"
    );
    let stopped = logs.named("lane.blocked_on_owner");
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    let idle = &stopped[0]["waits"];
    assert!(
        idle.contains("everything left waits for a person to act")
            && idle.contains("waits on you (anyone who may merge)"),
        "{idle}"
    );
    let news = tracker::news(
        &harness.sql(),
        tracker::Cursor::START,
        harness.clock.now() + tracker::SETTLED_AFTER,
        tracker::USAGE_LIMIT_ENDED,
    )
    .unwrap();
    let item = news
        .items
        .iter()
        .find(|item| item.kind == tracker::NewsKind::WaitingOnPeople)
        .unwrap();
    assert!(
        item.says.contains("waits on you (anyone who may merge)"),
        "{item:?}"
    );
    gh.owner_merges(1, method);
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    assert_eq!(settled.len(), 1, "{settled:?}");
    let Ok(Outcome::Landed(landed)) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert_eq!(landed.commit(), gh.merge_commit(1));
    assert_eq!(landed.commit(), support::remote_head(&harness));
    assert_ne!(landed.commit(), pushed);
    assert_eq!(landed.merged_files(), Some(MergedFiles::SameAsGated));
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
    assert_eq!(unit(&harness, id).state, State::Done);
    assert_eq!(
        tracker::landed_commit(&harness.sql(), id).unwrap(),
        Some(gh.merge_commit(1))
    );
    assert_eq!(local_branch(&harness), "");
    assert_eq!(gh.called("pr merge"), 1, "{:?}", gh.calls());
}

#[test]
fn a_squash_merge_the_owner_made_while_no_lane_ran_ends_the_unit_landed_with_githubs_commit() {
    landed_by_the_owner("--squash");
}

#[test]
fn a_lane_run_until_empty_asks_every_due_function_before_it_stops_on_the_owner() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    assert_eq!(unit(&harness, id).state, State::Waiting);
    gh.owner_merges(1, "--squash");
    harness.clock.advance(EVERY);
    let others_due = Cell::new(2);
    let another_function_first = |_: &mut Store| match others_due.get() {
        0 => Between::NothingDue,
        left => {
            others_due.set(left - 1);
            Between::Ran(format!("other-{left}"))
        }
    };
    let settled = lane
        .work_with(
            Mode::UntilEmpty,
            harness.clock.as_ref(),
            &another_function_first,
        )
        .unwrap();
    assert!(
        matches!(
            settled.last().map(|one| &one.ended),
            Some(Ok(Outcome::Landed(_)))
        ),
        "the probe runs after the other due functions, so the merge is read before the lane stops: {settled:?}"
    );
    assert_eq!(unit(&harness, id).state, State::Done);
}

#[test]
fn a_lane_stops_asking_once_a_function_comes_round_again() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    let asked = Cell::new(0);
    let always_due = |_: &mut Store| {
        asked.set(asked.get() + 1);
        assert!(
            asked.get() <= 2,
            "stop when a due function repeats, even before the first PR check"
        );
        Between::Ran(String::from("always"))
    };
    lane.work_with(Mode::UntilEmpty, harness.clock.as_ref(), &always_due)
        .unwrap();
    assert_eq!(unit(&harness, id).state, State::Waiting);
    let waiting = tracker::wait_of(&harness.sql(), id, harness.clock.now())
        .unwrap()
        .unwrap();
    assert!(
        waiting.only_the_operator_moves().is_none(),
        "check permissions before attributing a merge to the operator"
    );
    assert_eq!(
        asked.get(),
        2,
        "asked once, then once more to see it repeat"
    );
}

fn report_merge_on_pr_branch_only(harness: &Harness, gh: &FakeGh, lane: &Lane<'_>) -> UnitId {
    let id = add(harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let commit = gh.head_of(1);
    assert_ne!(commit, support::remote_head(harness));
    assert_eq!(
        support::git(
            &harness.root,
            &["rev-parse", &format!("{commit}^{{commit}}")]
        ),
        commit
    );
    std::fs::write(gh.pr(1).join("state"), "MERGED").unwrap();
    std::fs::write(gh.pr(1).join("merge_commit"), commit).unwrap();
    harness.clock.advance(EVERY);
    lane.ask_github();
    id
}

#[test]
fn a_merge_on_the_pull_request_branch_alone_never_lands() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = report_merge_on_pr_branch_only(&harness, &gh, &lane);
    let before = harness.clock.now();
    let settled = lane.work(Mode::Once);
    let Err(Stop::Broken(error)) = &settled[0].ended else {
        panic!("require the merge commit on main before landing: {settled:?}");
    };
    let why = error.to_string();
    assert!(
        why.contains("#1") && why.contains(&gh.head_of(1)) && why.contains("main"),
        "{why}"
    );
    assert_eq!(
        harness.clock.now().duration_since(before),
        SignedDuration::from_secs(10)
    );
    assert_ne!(unit(&harness, id).state, State::Done);
    assert_eq!(tracker::landed_commit(&harness.sql(), id).unwrap(), None);
}

#[test]
fn a_delayed_merge_lands_once_even_when_the_base_has_advanced_past_it() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = report_merge_on_pr_branch_only(&harness, &gh, &lane);
    let origin = harness.origin.clone();
    let commit = gh.head_of(1);
    harness.clock.on_sleep(move |_| {
        support::git(&origin, &["update-ref", "refs/heads/main", &commit]);
        support::push_elsewhere(&origin, "later", "later");
    });
    let settled = lane.work(Mode::Once);
    harness.clock.clear_on_sleep();
    assert_eq!(
        support::git(&harness.origin, &["rev-parse", "main^"]),
        gh.head_of(1),
        "wait for the base to contain the reported merge"
    );
    assert!(
        matches!(&settled[..], [Settled { ended: Ok(Outcome::Landed(landed)), .. }] if landed.commit() == gh.head_of(1)),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, id).state, State::Done);
    assert_eq!(
        tracker::landed_commit(&harness.sql(), id).unwrap(),
        Some(gh.head_of(1))
    );
    assert!(lane.work(Mode::Once).is_empty());
}

#[test]
fn a_merge_commit_the_owner_made_ends_the_unit_landed_with_that_commit() {
    landed_by_the_owner("--merge");
}

#[test]
fn a_factory_merged_pull_request_is_merged_by_the_lane_once_its_checks_pass() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    assert!(matches!(settled[0].ended, Err(Stop::Suspended { .. })));
    gh.checks_on_head(1, PASSED_TEST);
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Landed(landed)) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert_eq!(landed.commit(), gh.merge_commit(1));
    assert_eq!(unit(&harness, id).state, State::Done);
    let merges: Vec<String> = gh
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("pr merge"))
        .collect();
    assert_eq!(
        merges,
        vec![format!(
            "pr merge 1 --squash --match-head-commit {}",
            gh.head_of(1)
        )]
    );
}

const CONTRIBUTOR: &str = "Contributor <writer@example.test>";
const ORIGINAL: &str = "https://github.test/o/r/pull/1";

fn contributed(kind: &str) -> (Harness, FakeGh, String) {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let root = &harness.root;
    let project = "https://github.com/o/r.git";
    let alias = format!("url.{}.insteadOf", harness.origin.display());
    support::git(root, &["config", &alias, project]);
    support::git(root, &["remote", "set-url", "origin", project]);
    support::git(root, &["switch", "-c", "contributed"]);
    std::fs::write(root.join("contributed"), "from the fork").unwrap();
    support::git(root, &["add", "contributed"]);
    support::git(
        root,
        &["commit", "--author", CONTRIBUTOR, "-m", "Contribute a file"],
    );
    let head = support::git(root, &["rev-parse", "HEAD"]);
    support::git(root, &["switch", "main"]);
    support::fake_gh::fork_opens_from(&gh.state, "contributed", "", "[]");
    std::fs::write(gh.pr(1).join("fork"), &head).unwrap();
    std::fs::write(gh.pr(1).join("author"), "writer").unwrap();
    let payload = serde_json::json!({
        "repo": "o/r", "number": 1, "url": ORIGINAL, "head": head, "author": "writer",
        "co_authors": [CONTRIBUTOR], "confirmed_by": "keeper", "note": "Finish the greeting", "text": null
    });
    let new = tracker::NewUnit {
        title: "Finish pull request #1",
        body: "Finish the greeting",
        kind,
        needs: &[],
        starts_from: Some(&head),
        payload: Some(&payload),
        labels: &[],
        priority: 0,
    };
    Tracker::new(&mut harness.store())
        .ensure_outside("pull:o/r#1", &new, harness.clock.now())
        .unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    (harness, gh, head)
}

#[test]
fn a_squash_credits_the_contribution_and_only_landing_closes_the_original() {
    let (harness, gh, head) = contributed("factory");
    let lane = Lane::new(&harness, &gh);
    let first = lane.work(Mode::Once);
    assert!(
        matches!(first[0].ended, Err(Stop::Suspended { .. })),
        "{first:?}"
    );
    let body = gh.pr_file(2, "body");
    assert!(
        body.contains(ORIGINAL) && body.contains("@writer") && body.contains(&head),
        "{body}"
    );
    assert_eq!(gh.state_of(1), "OPEN");
    assert_eq!(gh.pr_file(1, "said"), "");
    gh.checks_on_head(2, PASSED_TEST);
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    let message = support::git(&harness.origin, &["log", "-1", "--format=%B", "main"]);
    assert!(
        message.ends_with(&format!("Co-authored-by: {CONTRIBUTOR}")),
        "{message}"
    );
    assert_eq!(
        support::remote_file(&harness, "contributed"),
        "from the fork"
    );
    assert_eq!(gh.state_of(1), "CLOSED", "{:?}", gh.calls());
    assert_eq!(gh.called("pr comment 1 "), 1);
    assert!(
        gh.pr_file(1, "said")
            .contains("https://github.test/o/r/pull/2")
    );
}

#[test]
fn a_direct_landing_keeps_the_author_and_links_the_original_to_the_commit() {
    let (harness, gh, _) = contributed("owner");
    let mut lane = Lane::new(&harness, &gh);
    lane.owner_program = support::fix_and_check;
    let settled = lane.work(Mode::Once);
    let Ok(Outcome::Landed(landed)) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    let author = support::git(
        &harness.origin,
        &[
            "log",
            "-1",
            "--format=%an <%ae>",
            "main",
            "--",
            "contributed",
        ],
    );
    assert_eq!(author, CONTRIBUTOR);
    assert_eq!(gh.state_of(1), "CLOSED", "{:?}", gh.calls());
    assert!(gh.pr_file(1, "said").contains(&format!(
        "https://github.test/o/r/commit/{}",
        landed.commit()
    )));
}

#[test]
fn a_factory_merged_pull_request_a_human_merged_first_still_ends_landed() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    gh.checks_on_head(1, PASSED_TEST);
    harness.clock.advance(EVERY);
    lane.ask_github();
    gh.owner_merges(1, "--squash");
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Landed(landed)) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert_eq!(landed.commit(), gh.merge_commit(1));
    assert_eq!(unit(&harness, id).state, State::Done);
    assert_eq!(gh.called("pr merge"), 2, "{:?}", gh.calls());
}

fn files_merged(harness: &Harness, gh: &FakeGh, id: UnitId, work: impl FnOnce()) -> MergedFiles {
    let ((), log) = support::captured(work);
    let merged = log.named("pull_request.merged");
    assert_eq!(merged.len(), 1, "{merged:?}");
    let recorded: String = harness
        .sql()
        .query_row(
            "SELECT result FROM effect WHERE unit = ?1 AND kind = ?2",
            rusqlite::params![id.0, tracker::PULL_REQUEST_LANDED_STEP],
            |row| row.get(0),
        )
        .unwrap();
    let recorded: serde_json::Value = serde_json::from_str(&recorded).unwrap();
    let files: MergedFiles = serde_json::from_value(recorded["files"].clone()).unwrap();
    assert_eq!(recorded["commit"], gh.merge_commit(1));
    assert_eq!(merged[0]["files"], files.name());
    assert_eq!(unit(harness, id).state, State::Done);
    assert_eq!(
        tracker::landed_commit(&harness.sql(), id).unwrap(),
        Some(gh.merge_commit(1))
    );
    files
}

#[test]
fn a_base_that_moves_right_before_the_merge_lands_files_the_gate_never_ran_on() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    let elsewhere = harness.dir.path().join("elsewhere");
    support::git(
        harness.dir.path(),
        &["clone", "-q", harness.origin.to_str().unwrap(), "elsewhere"],
    );
    std::fs::write(elsewhere.join("other.txt"), "from main").unwrap();
    support::git(&elsewhere, &["add", "-A"]);
    support::git(&elsewhere, &["commit", "-q", "-m", "elsewhere: other"]);
    gh.hook_before(
        "pr-merge",
        &format!("git -C '{}' push -q origin main", elsewhere.display()),
    );
    harness.plan(SessionPlan::done("hello, world"));
    let files = files_merged(&harness, &gh, id, || {
        let settled = lane.work(Mode::UntilEmpty);
        assert_eq!(
            landed_files(&settled),
            Some(MergedFiles::DifferentFromGated)
        );
    });
    assert!(gh.ran_hook_before("pr-merge"));
    assert_eq!(files, MergedFiles::DifferentFromGated);
}

#[test]
fn a_head_the_owner_pushed_and_merged_with_no_gate_lands_files_the_gate_never_ran_on() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    let gated = gh.head_of(1);
    let owners = harness.dir.path().join("owners");
    support::git(
        harness.dir.path(),
        &[
            "clone",
            "-q",
            "-b",
            &gh.branch_of(1),
            harness.origin.to_str().unwrap(),
            "owners",
        ],
    );
    std::fs::write(owners.join("notes.txt"), "by the owner").unwrap();
    support::git(&owners, &["add", "-A"]);
    support::git(&owners, &["commit", "-q", "-m", "owner: notes"]);
    support::git(&owners, &["push", "-q", "origin", &gh.branch_of(1)]);
    assert_ne!(gh.head_of(1), gated);
    gh.owner_merges(1, "--squash");
    harness.clock.advance(EVERY);
    let files = files_merged(&harness, &gh, id, || {
        let settled = lane.work(Mode::UntilEmpty);
        assert_eq!(
            landed_files(&settled),
            Some(MergedFiles::DifferentFromGated)
        );
    });
    assert_eq!(files, MergedFiles::DifferentFromGated);
}

#[test]
fn a_landing_journaled_before_files_were_compared_replays_as_unknown() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    gh.owner_merges(1, "--squash");
    harness.clock.advance(EVERY);
    assert!(support::killed_after(
        |command| command.contains("^{tree}"),
        || {
            lane.work(Mode::UntilEmpty);
        }
    ));
    let ended_as_before = harness
        .sql()
        .execute(
            "UPDATE effect SET result = json_quote(json_extract(input, '$.commit')), ended_at = started_at
             WHERE kind = ?1 AND result IS NULL",
            [tracker::PULL_REQUEST_LANDED_STEP],
        )
        .unwrap();
    assert_eq!(ended_as_before, 1);
    let settled = lane.work(Mode::UntilEmpty);
    assert_eq!(landed_files(&settled), Some(MergedFiles::Unknown));
    assert_eq!(unit(&harness, id).attempt, 1);
    assert_eq!(
        tracker::landed_commit(&harness.sql(), id).unwrap(),
        Some(gh.merge_commit(1))
    );
}

#[test]
fn a_lane_run_until_empty_keeps_polling_a_factory_merged_pull_request() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    harness.plan(SessionPlan::done("hello, world"));
    let polls = Cell::new(0);
    let merge_on_the_third = |_: &mut Store| {
        polls.set(polls.get() + 1);
        if polls.get() == 1 {
            gh.checks_on_head(1, RUNNING_TEST);
        }
        if polls.get() == 3 {
            gh.checks_on_head(1, PASSED_TEST);
        }
        Between::NothingDue
    };
    let settled = lane
        .work_with(
            Mode::UntilEmpty,
            harness.clock.as_ref(),
            &merge_on_the_third,
        )
        .unwrap();
    assert!(polls.get() >= 3, "{}", polls.get());
    assert!(
        matches!(settled.last().unwrap().ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, id).state, State::Done);
}

fn handed_to_the_lander(harness: &Harness) -> UnitId {
    let mut store = harness.store();
    let id = Tracker::new(&mut store)
        .add("land it", "x", "elsewhere", harness.clock.now())
        .unwrap();
    let claim = Tracker::new(&mut store)
        .claim("other", support::TTL, harness.clock.now())
        .unwrap()
        .unwrap();
    assert_eq!(claim.unit.id, id);
    Tracker::new(&mut store)
        .hand_off(
            id,
            claim.attempt,
            &tracker::HandOff {
                commit: support::remote_head(harness),
                base: support::remote_head(harness),
                checked: serde_json::json!({}),
                checks: serde_json::json!([]),
                scope: None,
            },
            harness.clock.now(),
        )
        .unwrap();
    id
}

fn waits_at_a_cap_of(harness: &Harness, cap: u32) -> tracker::Wait {
    Tracker::new(&mut harness.store())
        .with_queue_cap(cap)
        .claim("lane", support::TTL, harness.clock.now())
        .unwrap()
        .unwrap_err()
}

fn suspends_one(lane: &Lane<'_>, id: UnitId) {
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(&settled[..], [Settled { unit, ended: Err(Stop::Suspended { .. }), .. }] if *unit == id),
        "{settled:?}"
    );
}

#[test]
fn a_cap_held_by_the_lander_and_a_pull_request_names_how_many_of_each() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    std::fs::write(gh.state.join("checks"), RUNNING_TEST).unwrap();
    let first = add(&harness, "factory");
    harness.plan(SessionPlan::done("hello, world"));
    suspends_one(&lane, first);
    handed_to_the_lander(&harness);
    handed_to_the_lander(&harness);
    add(&harness, "factory");
    let said = waits_at_a_cap_of(&harness, 3).to_string();
    assert!(
        said.contains("1 open pull request and 2 candidates for the lander"),
        "{said}"
    );
}

#[test]
fn a_long_run_of_factory_merges_holds_the_cap_only_with_pull_requests_that_can_still_merge() {
    const CAP: u32 = 3;
    const UNITS: usize = 9;
    const REFUSED: usize = 4;
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    std::fs::write(gh.state.join("checks"), RUNNING_TEST).unwrap();
    let units: Vec<UnitId> = (0..UNITS).map(|_| add(&harness, "factory")).collect();
    for n in 0..UNITS {
        harness.plan(support::fixes_and_writes(&format!("part-{n}.txt")));
    }
    let open = CAP as usize;
    for id in &units[..open] {
        let mut lane = Lane::new(&harness, &gh);
        lane.queue_cap = Some(CAP);
        suspends_one(&lane, *id);
    }
    for next in open..UNITS {
        let wait = waits_at_a_cap_of(&harness, CAP);
        assert_eq!(
            wait,
            tracker::Wait::QueueFull {
                cap: CAP.into(),
                held_by: tracker::QueueHeld {
                    open_pull_requests: CAP,
                    lander_candidates: 0
                }
            }
        );
        let said = wait.to_string();
        assert!(
            said.contains("3 open pull requests") && !said.contains("lander"),
            "{said}"
        );
        let turn = next - open;
        let green = units[turn];
        let number = u64::try_from(turn + 1).unwrap();
        gh.checks_on_head(number, PASSED_TEST);
        let refusal = gh.state.join("refuse_merge");
        if turn == REFUSED {
            std::fs::write(&refusal, "a review is required").unwrap();
        }
        let mut lane = Lane::new(&harness, &gh);
        lane.queue_cap = Some(CAP);
        harness.clock.advance(EVERY);
        lane.ask_github();
        let settled = lane.work(Mode::Once);
        assert_eq!(settled.len(), 1, "{settled:?}");
        assert_eq!(settled[0].unit, green, "{settled:?}");
        if turn == REFUSED {
            assert_eq!(unit(&harness, green).state, State::Stuck, "{settled:?}");
            assert_eq!(gh.state_of(number), "OPEN");
            std::fs::remove_file(&refusal).unwrap();
        } else {
            assert_eq!(unit(&harness, green).state, State::Done, "{settled:?}");
            assert_eq!(gh.state_of(number), "MERGED");
        }
        suspends_one(&lane, units[next]);
    }
}

#[test]
fn no_unit_is_claimed_while_the_cap_is_held_by_the_landers_queue_and_open_pull_requests() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let mut lane = Lane::new(&harness, &gh);
    lane.queue_cap = Some(2);
    let first = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let second = handed_to_the_lander(&harness);
    let third = add(&harness, "owner");
    let mut store = harness.store();
    let wait = Tracker::new(&mut store)
        .with_queue_cap(2)
        .claim("lane", support::TTL, harness.clock.now())
        .unwrap()
        .unwrap_err();
    assert_eq!(
        wait,
        tracker::Wait::QueueFull {
            cap: 2.into(),
            held_by: tracker::QueueHeld {
                open_pull_requests: 1,
                lander_candidates: 1
            }
        }
    );
    Tracker::new(&mut store)
        .park(second, "out of the way", harness.clock.now())
        .unwrap();
    lane.ask_github();
    let wait = Tracker::new(&mut store)
        .with_queue_cap(1)
        .claim("lane", support::TTL, harness.clock.now())
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(&wait, tracker::Wait::QueueFullOnTheOwner { on_the_owner, .. } if on_the_owner[0].contains(&format!("unit {first}"))),
        "{wait:?}"
    );
    drop(store);
    lane.queue_cap = Some(1);
    let settled = lane.work(Mode::UntilEmpty);
    assert!(settled.is_empty(), "{settled:?}");
    assert_eq!(unit(&harness, third).state, State::Queued);
}

#[test]
fn the_pull_request_probes_are_registered_under_their_names() {
    let names: Vec<String> = lane::pull_request_probes(
        &Gh::on(lane::VirtualClock::new(support::start())),
        &Repo::new("/no/checkout"),
        EVERY,
    )
    .into_iter()
    .map(|probe| probe.name)
    .collect();
    assert_eq!(names, vec![PR_PROBE, OWNER_PR_PROBE, STACK_LANDER_PR_PROBE]);
    assert!(tracker::waits_on_the_owner(OWNER_PR_PROBE));
    assert!(!tracker::waits_on_the_owner(STACK_LANDER_PR_PROBE));
    assert!(!tracker::waits_on_the_owner(PR_PROBE));
}

#[test]
fn a_merge_github_refuses_leaves_the_unit_stuck_with_githubs_reason() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    std::fs::write(gh.state.join("refuse_merge"), "a review is required").unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Cant { why }) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("a review is required"), "{why}");
    assert_eq!(unit(&harness, id).state, State::Stuck);
}

#[test]
fn a_merge_that_met_a_server_error_is_asked_again_and_lands_with_no_new_session() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    let refusal = gh.state.join("refuse_merge");
    std::fs::write(&refusal, "HTTP 502: Bad Gateway").unwrap();
    let calls = gh.state.join("calls");
    harness.clock.on_sleep(move |_| {
        if std::fs::read_to_string(&calls)
            .unwrap()
            .contains("pr merge")
        {
            let _ = std::fs::remove_file(&refusal);
        }
    });
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    assert!(gh.called("pr merge") >= 2, "{:?}", gh.calls());
    assert_eq!(starts_of(&harness, "claude").len(), 1);
}

#[test]
fn a_merge_refused_while_github_has_not_decided_whether_it_can_merge_is_waited_on_and_made_again() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    std::fs::write(gh.state.join("undecided_merges"), "1").unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(gh.called("pr merge"), 2, "{:?}", gh.calls());
    assert_eq!(starts_of(&harness, "claude").len(), 1);
}

#[test]
fn a_merge_github_keeps_refusing_while_undecided_ends_the_unit_after_its_tries() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    std::fs::write(gh.state.join("undecided_merges"), "100").unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Cant { why }) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("not mergeable"), "{why}");
    assert_eq!(
        gh.called("pr merge"),
        lane::UNDECIDED_MERGE_TRIES as usize,
        "{:?}",
        gh.calls()
    );
    assert_eq!(unit(&harness, id).state, State::Stuck);
}

fn refuses_for_the_rate_limit() -> String {
    format!("echo '{RATE_LIMITED}' >&2\nexit 1")
}

#[test]
fn an_empty_list_after_create_is_read_again_and_the_same_attempt_lands() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    gh.hook_before("pr-create", r#": > "$FAKE_GH_STATE/empty-lists""#);
    let hidden = gh.state.join("empty-lists");
    harness.clock.on_sleep(move |_| {
        if hidden.exists() {
            std::fs::remove_file(&hidden).unwrap();
        }
    });
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::UntilEmpty);
    assert_eq!(gh.called("pr create"), 1);
    assert_eq!(gh.pull_requests().len(), 1);
    assert_eq!(gh.called("pr list"), 3);
    landed_alone(&harness, &gh, id, &settled);
}

#[test]
fn three_empty_lists_after_create_end_the_attempt_without_another_create() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    add(&harness, "factory");
    gh.hook_before("pr-create", r#": > "$FAKE_GH_STATE/empty-lists""#);
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    assert_eq!(gh.called("pr create"), 1);
    assert_eq!(gh.called("pr list"), 4);
    let Err(Stop::Broken(error)) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert!(
        error
            .to_string()
            .contains("no open pull request right after gh pr create made one"),
        "{error}"
    );
}

#[test]
fn a_merge_refused_for_githubs_rate_limit_is_made_again_and_is_not_taken_for_a_refusal_to_merge() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    gh.hook_before("pr-merge", &refuses_for_the_rate_limit());
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::UntilEmpty);
    assert!(gh.ran_hook_before("pr-merge"));
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(gh.called("pr merge"), 1);
    assert_eq!(gh.called("api rate_limit"), 1);
}

#[test]
fn reading_a_merge_back_refused_for_githubs_rate_limit_is_read_again_in_the_same_attempt() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    gh.hook_before("pr-view-refused", &refuses_for_the_rate_limit());
    gh.hook_before(
        "pr-merge",
        "cp -p \"$FAKE_GH_STATE/before-pr-view-refused\" \"$FAKE_GH_STATE/before-pr-view\"",
    );
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::UntilEmpty);
    assert!(gh.ran_hook_before("pr-merge") && gh.ran_hook_before("pr-view"));
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(gh.called("pr merge"), 1);
}

#[test]
fn a_merge_github_queues_is_waited_for_until_github_makes_it() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    std::fs::write(gh.state.join("queue_merge"), "").unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let polls_in_the_queue = Cell::new(0);
    let merges_on_the_third = |_: &mut Store| {
        if gh.pr(1).join("queued").exists() {
            polls_in_the_queue.set(polls_in_the_queue.get() + 1);
        }
        if polls_in_the_queue.get() == 3 {
            let waiting = waits_on(&harness, id);
            assert!(waiting[0].contains(".queue:"), "{waiting:?}");
            gh.owner_merges(1, "--squash");
        }
        Between::NothingDue
    };
    let settled = lane
        .work_with(
            Mode::UntilEmpty,
            harness.clock.as_ref(),
            &merges_on_the_third,
        )
        .unwrap();
    let Ok(Outcome::Landed(landed)) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert_eq!(landed.commit(), gh.merge_commit(1));
    assert_eq!(unit(&harness, id).state, State::Done);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(gh.called("pr merge 1 --squash --match-head-commit"), 1);
}

fn queued(harness: &Harness, gh: &FakeGh, lane: &Lane<'_>) -> UnitId {
    let id = ready_to_queue(harness, gh, lane);
    lane.work(Mode::Once);
    assert_eq!(gh.called("pr merge"), 1);
    assert!(gh.pr(1).join("queued").exists());
    id
}

fn ready_to_queue(harness: &Harness, gh: &FakeGh, lane: &Lane<'_>) -> UnitId {
    let id = add(harness, "factory");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    std::fs::write(gh.state.join("queue_merge"), "").unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    lane.ask_github();
    id
}

fn read_entry(lane: &Lane<'_>) {
    lane.harness.clock.advance(EVERY);
    lane.ask_github();
    lane.work(Mode::WithoutWaiting);
}

fn removed(gh: &FakeGh, id: &str, reason: &str) {
    let commit = std::fs::read_to_string(gh.pr(1).join("queued")).unwrap();
    std::fs::remove_file(gh.pr(1).join("queued")).unwrap();
    std::fs::write(
        gh.pr(1).join("removals"),
        serde_json::json!([{"id":id,"reason":reason,"actor":{"login":"keeper"},"beforeCommit":{"oid":commit.trim()}}]).to_string(),
    )
    .unwrap();
}

#[test]
fn a_build_interrupted_after_github_queued_the_head_does_not_queue_it_twice() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = interrupted_after_queueing(&harness, &gh, &lane);
    let next = Lane {
        build: support::next_build(),
        ..Lane::new(&harness, &gh)
    };
    next.work(Mode::Once);
    read_entry(&next);
    assert_eq!(gh.called("pr merge"), 1);
    assert_eq!(unit(&harness, id).attempt, 1);
    assert_eq!(unit(&harness, id).state, State::Waiting);
    gh.owner_merges(1, "--squash");
    read_entry(&next);
    assert_eq!(unit(&harness, id).state, State::Done);
}

fn interrupted_after_queueing(harness: &Harness, gh: &FakeGh, lane: &Lane<'_>) -> UnitId {
    let id = ready_to_queue(harness, gh, lane);
    assert!(support::killed_after(
        |command| command.starts_with("pr merge"),
        || {
            lane.work(Mode::Once);
        }
    ));
    id
}

#[test]
fn a_removal_during_a_restart_is_respected_even_before_the_first_poll() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let id = interrupted_after_queueing(&harness, &gh, &Lane::new(&harness, &gh));
    removed(&gh, "first", "MANUAL");
    let next = Lane {
        build: support::next_build(),
        ..Lane::new(&harness, &gh)
    };
    next.work(Mode::Once);
    read_entry(&next);
    assert_eq!(gh.called("pr merge"), 1);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert!(answers_of_the_wait(&harness, id).contains("keeper removed pull request #1"));
}

#[test]
fn a_queue_failure_before_the_first_poll_starts_a_repair_with_the_log() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    queued(&harness, &gh, &lane);
    std::fs::write(gh.pr(1).join("checks.queued"), FAILED_TEST).unwrap();
    std::fs::write(gh.state.join("log"), "the queue failed immediately").unwrap();
    removed(&gh, "first", "CI_FAILURE");
    harness.plan(SessionPlan::writes("fix.txt", "fixed"));
    read_entry(&lane);
    let starts = starts_of(&harness, "claude");
    assert_eq!(starts.len(), 2);
    assert!(support::prompt_of(&starts[1]).contains("the queue failed immediately"));
    assert_eq!(gh.called("pr merge"), 1);
}

#[test]
fn a_queue_failure_with_no_failed_check_explains_the_missing_log() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    queued(&harness, &gh, &lane);
    removed(&gh, "first", "CI_FAILURE");
    harness.plan(SessionPlan::writes("fix.txt", "fixed"));
    read_entry(&lane);
    let starts = starts_of(&harness, "claude");
    assert_eq!(starts.len(), 2);
    assert!(support::prompt_of(&starts[1]).contains("no failure log was available"));
}

#[test]
fn a_failed_merge_queue_check_repairs_the_combination_even_on_another_build() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = queued(&harness, &gh, &lane);
    read_entry(&lane);
    support::push_elsewhere(&harness.origin, "base.txt", "new base");
    std::fs::write(gh.pr(1).join("queued"), "combined").unwrap();
    std::fs::write(gh.pr(1).join("checks.combined"), FAILED_TEST).unwrap();
    std::fs::write(gh.state.join("log"), "the combination broke the greeting").unwrap();
    removed(&gh, "first", "CI_FAILURE");
    harness.clock.advance(EVERY);
    lane.ask_github();
    std::fs::write(gh.pr(1).join("removals"), "[]").unwrap();
    let next = Lane {
        build: support::next_build(),
        ..Lane::new(&harness, &gh)
    };
    harness.plan(SessionPlan::writes("fix.txt", "fixed"));
    let settled = next.work(Mode::WithoutWaiting);
    let starts = starts_of(&harness, "claude");
    assert_eq!(starts.len(), 2, "{settled:?}");
    let prompt = support::prompt_of(&starts[1]);
    for told in [
        "merge queue",
        "The check test failed",
        "the combination broke the greeting",
    ] {
        assert!(prompt.contains(told), "{prompt}");
    }
    assert_eq!(
        support::git(
            &gh.origin,
            &["show", &format!("{}:base.txt", gh.branch_of(1))]
        ),
        "new base"
    );
    assert_eq!(gh.called("pr merge"), 1);
    assert_eq!(gh.called("run view --job 99 --log-failed"), 1);
    assert_eq!(unit(&harness, id).attempt, 1);
    read_entry(&next);
    assert_eq!(unit(&harness, id).state, State::Done);
    assert_eq!(gh.called("pr merge"), 2);
}

#[test]
fn an_entry_not_shown_yet_and_a_previous_removal_do_not_send_the_pull_request_back() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = ready_to_queue(&harness, &gh, &lane);
    std::fs::write(
        gh.pr(1).join("removals"),
        r#"[{"id":"earlier","reason":"CI_FAILURE","actor":null,"beforeCommit":null}]"#,
    )
    .unwrap();
    lane.work(Mode::Once);
    std::fs::remove_file(gh.pr(1).join("queued")).unwrap();
    read_entry(&lane);
    assert!(answers_of_the_wait(&harness, id).contains("waiting for GitHub to show"));
    std::fs::write(gh.pr(1).join("queued"), "combined").unwrap();
    read_entry(&lane);
    std::fs::remove_file(gh.pr(1).join("queued")).unwrap();
    read_entry(&lane);
    assert_eq!(unit(&harness, id).state, State::Waiting);
    assert_eq!(gh.called("pr merge"), 1);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    gh.owner_merges(1, "--squash");
    read_entry(&lane);
    assert_eq!(unit(&harness, id).state, State::Done);
}

#[test]
fn a_person_who_removed_the_pull_request_is_named_and_wf_does_not_queue_it_again() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = queued(&harness, &gh, &lane);
    read_entry(&lane);
    std::fs::remove_file(gh.pr(1).join("queued")).unwrap();
    gh.checks_on_head(1, FAILED_TEST);
    std::fs::write(
        gh.pr(1).join("removals"),
        r#"[
        {"id":"older","reason":"CI_FAILURE","actor":null},
        {"id":"first","reason":"MANUAL","actor":{"login":"keeper"},"beforeCommit":null}
    ]"#,
    )
    .unwrap();
    for _ in 0..2 {
        read_entry(&lane);
        let answer = answers_of_the_wait(&harness, id);
        assert!(
            answer.contains("keeper removed pull request #1"),
            "{answer}"
        );
    }
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(gh.called("pr merge"), 1);
}

#[test]
fn a_review_after_manual_removal_starts_a_fix_before_another_merge() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = queued(&harness, &gh, &lane);
    read_entry(&lane);
    removed(&gh, "first", "MANUAL");
    read_entry(&lane);
    assert!(answers_of_the_wait(&harness, id).contains("keeper removed"));
    std::fs::write(
        gh.pr(1).join("reviews"),
        serde_json::json!([{
            "author":{"login":"keeper"}, "body":"include the missing example",
            "state":"CHANGES_REQUESTED", "commit":{"oid":gh.head_of(1)}
        }])
        .to_string(),
    )
    .unwrap();
    harness.plan(SessionPlan::writes("example.txt", "example"));
    read_entry(&lane);
    let starts = starts_of(&harness, "claude");
    assert_eq!(starts.len(), 2);
    assert!(support::prompt_of(&starts[1]).contains("include the missing example"));
    assert_eq!(gh.called("pr merge"), 1);
}

#[test]
fn a_conflict_after_the_only_queue_retry_still_gets_its_own_repair() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    queued(&harness, &gh, &lane);
    removed(&gh, "first", "CI_TIMEOUT");
    read_entry(&lane);
    std::fs::write(gh.state.join("queue_merge"), "").unwrap();
    read_entry(&lane);
    read_entry(&lane);
    assert_eq!(gh.called("pr merge"), 2);
    read_entry(&lane);
    support::push_elsewhere(&harness.origin, GREETING, "hi");
    removed(&gh, "second", "MERGE_CONFLICT");
    harness.plan(SessionPlan::done("hello, world"));
    read_entry(&lane);
    let starts = starts_of(&harness, "claude");
    assert_eq!(starts.len(), 2);
    assert!(support::prompt_of(&starts[1]).contains(lane::CONFLICT_FINDINGS));
    assert_eq!(gh.called("pr merge"), 2);
}

#[test]
fn another_removal_pauses_before_one_retry_then_hands_back_with_the_reason() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = queued(&harness, &gh, &lane);
    read_entry(&lane);
    removed(&gh, "first", "CI_TIMEOUT");
    read_entry(&lane);
    assert_eq!(gh.called("pr merge"), 1);
    let waiting = waits_on(&harness, id);
    assert!(waiting[0].starts_with("after:"), "{waiting:?}");
    std::fs::write(gh.state.join("queue_merge"), "").unwrap();
    let next = Lane {
        build: support::next_build(),
        ..Lane::new(&harness, &gh)
    };
    read_entry(&next);
    read_entry(&next);
    assert_eq!(gh.called("pr merge"), 2);
    read_entry(&next);
    removed(&gh, "second", "UNKNOWN_REASON");
    harness.clock.advance(EVERY);
    next.ask_github();
    let settled = next.work(Mode::WithoutWaiting);
    assert!(
        matches!(&settled[..], [only] if matches!(&only.ended, Ok(Outcome::HandedBack {why}) if why.contains("UNKNOWN_REASON"))),
        "{settled:?}"
    );
    assert_eq!(gh.called("pr merge"), 2);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
}

#[test]
fn rejoining_the_queue_and_repairing_its_checks_share_the_round_limit() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = queued(&harness, &gh, &lane);
    read_entry(&lane);
    removed(&gh, "first", "CI_TIMEOUT");
    read_entry(&lane);
    std::fs::write(gh.state.join("queue_merge"), "").unwrap();
    read_entry(&lane);
    read_entry(&lane);
    std::fs::write(gh.pr(1).join("checks.queued"), FAILED_TEST).unwrap();
    std::fs::write(gh.state.join("log"), "combined checks failed").unwrap();
    for round in 1..=3 {
        read_entry(&lane);
        removed(&gh, &format!("failure-{round}"), "CI_FAILURE");
        if round < 3 {
            harness.plan(SessionPlan::writes("fix.txt", &round.to_string()));
            std::fs::write(gh.state.join("queue_merge"), "").unwrap();
        }
        read_entry(&lane);
        if round < 3 {
            read_entry(&lane);
        }
    }
    assert_eq!(unit(&harness, id).state, State::Stuck);
    assert_eq!(
        pull_requests::stuck_on(&harness, id),
        tracker::Cause::FixRounds
    );
    assert_eq!(starts_of(&harness, "claude").len(), 3);
    assert_eq!(gh.called("pr merge"), 4);
}

#[test]
fn an_owners_session_on_another_branch_pushes_the_units_own_name_and_a_lane_lands_it_once_that_tree_is_gone()
 {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "owner");
    let claim = harness.take(id);
    let taken = harness.owners_session();
    harness.session_answers(
        &taken,
        vec![
            support::Answer::Writes("hello, world"),
            support::Answer::Says(lane::Submitted::Done),
        ],
    );
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.gh = gh.shared();
    setup.settings.probes = lane.probes.iter().map(|probe| probe.name.clone()).collect();
    setup.taken_by = Some(taken.clone());
    let settled = lane::run(&mut setup, owner_merges, &claim);
    drop(setup);
    drop(store);
    assert!(
        matches!(settled.ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, id).state, State::Waiting);
    let session_head = support::git(
        &lane::work_tree(&harness.state_dir, id, 1),
        &["rev-parse", "HEAD"],
    );
    assert_eq!(
        support::git(&taken.checkout, &["rev-parse", "--abbrev-ref", "HEAD"]),
        support::SESSION_BRANCH,
        "the owner's checkout stays on its own branch"
    );
    let creates: Vec<String> = gh
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("pr create"))
        .collect();
    assert_eq!(creates.len(), 1, "{creates:?}");
    let own = harness.store_branch(1);
    assert!(creates[0].contains(&format!("--head {own}")), "{creates:?}");
    assert_eq!(
        support::git(
            &harness.origin,
            &["rev-parse", &format!("refs/heads/{own}")]
        ),
        session_head
    );
    assert!(
        std::process::Command::new("git")
            .args([
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{}", support::SESSION_BRANCH)
            ])
            .current_dir(&harness.origin)
            .output()
            .unwrap()
            .stdout
            .is_empty(),
        "the session's own branch name was never pushed"
    );
    support::git(
        &harness.root,
        &[
            "worktree",
            "remove",
            "--force",
            taken.checkout.to_str().unwrap(),
        ],
    );
    harness.clock.clear_on_sleep();
    std::fs::write(gh.pr(1).join(format!("checks.{session_head}")), FAILED_TEST).unwrap();
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(settled.last().unwrap().ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    let fix = starts_of(&harness, "claude");
    assert_eq!(fix.len(), 1, "only the lane's fix session was launched");
    assert_eq!(fix[0].dir, lane::work_tree(&harness.state_dir, id, 1));
    assert_eq!(
        support::git(&harness.origin, &["show", &format!("{own}:notes.txt")]),
        "fixed"
    );
    assert_eq!(
        support::git(
            &harness.origin,
            &["merge-base", "--is-ancestor", &session_head, &own]
        ),
        ""
    );
    gh.owner_merges(1, "--squash");
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    assert_eq!(settled.len(), 1, "{settled:?}");
    let Ok(Outcome::Landed(landed)) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert_eq!(landed.commit(), gh.merge_commit(1));
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
    assert_eq!(unit(&harness, id).state, State::Done);
    assert!(!taken.checkout.exists());
}

fn owner_merges_after_another_first_step(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    cx.gather(&workspace, "notes.md", |_| {
        Ok::<_, String>(String::from("Say it warmly."))
    })?;
    let said = cx.session(&workspace, &ask(&unit.body))?;
    let candidate = match support::outcome_of(said) {
        Ok(outcome) => return Ok(outcome),
        Err(lane::Said::Done { candidate, .. }) => candidate,
        Err(other) => unreachable!("{other:?}"),
    };
    match cx.check(&workspace, &candidate, &greeting_checks())? {
        lane::Verdict::Pass(checked) => {
            cx.land_by_pull_request(&workspace, checked, &pull_request(Merges::Project))
        }
        other => Ok(Outcome::Cant {
            why: format!("{other:?}"),
        }),
    }
}

#[test]
fn a_unit_waiting_on_its_pull_request_handed_back_by_another_build_keeps_that_pull_request() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    Lane::new(&harness, &gh).work(Mode::UntilEmpty);
    assert_eq!(unit(&harness, id).state, State::Waiting);
    let first = gh.head_of(1);
    gh.checks_on_head(1, FAILED_TEST);
    harness.clock.advance(EVERY);
    let next = Lane {
        build: support::next_build(),
        owner_program: owner_merges_after_another_first_step,
        ..Lane::new(&harness, &gh)
    };
    harness.plan(SessionPlan {
        writes: vec![(String::from("notes.txt"), String::from("again"))],
        ..SessionPlan::done("hello, world")
    });
    let settled = next.work(Mode::UntilEmpty);
    assert!(
        matches!(settled[0].ended, Err(Stop::FromAnotherBuild { .. })),
        "{settled:?}"
    );
    assert_eq!(settled[0].attempt, 1);
    assert!(
        tracker::not_counted(&harness.sql(), id, 1)
            .unwrap()
            .is_some()
    );
    let last = settled.last().unwrap();
    assert_eq!(last.attempt, 2, "{settled:?}");
    assert!(
        matches!(last.ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, id).state, State::Waiting);
    assert_eq!(gh.pull_requests().len(), 1);
    assert_eq!(gh.called("pr create"), 1, "{:?}", gh.calls());
    let pushed = gh.head_of(1);
    assert_ne!(pushed, first);
    assert_eq!(
        support::git(
            &gh.origin,
            &["merge-base", "--is-ancestor", &first, &pushed]
        ),
        ""
    );
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, OWNER_PR_PROBE, 1, &pushed)
    );
    gh.owner_merges(1, "--squash");
    harness.clock.advance(EVERY);
    let settled = next.work(Mode::UntilEmpty);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, id).state, State::Done);
}

#[test]
fn a_merge_refused_while_github_reports_an_earlier_head_waits_and_is_made_again() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    gh.hook_before(
        "pr-merge",
        &format!(
            "git --git-dir='{}' rev-parse 'refs/heads/{}^' > '{}'",
            gh.origin.display(),
            harness.store_branch(1),
            gh.pr(1).join("stale_head").display()
        ),
    );
    harness.plan(SessionPlan::done("hello, world"));
    let before = harness.clock.now();
    let settled = lane.work(Mode::UntilEmpty);
    assert!(gh.ran_hook_before("pr-merge"));
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(gh.called("pr merge"), 2, "{:?}", gh.calls());
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert!(harness.clock.now().duration_since(before) >= lane::STALE_HEAD_PAUSE);
}

#[test]
fn a_factory_merged_pull_request_no_check_reported_on_says_so_beside_its_wait() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    lane.ask_github();
    let waiting = tracker::wait_of(&harness.sql(), id, harness.clock.now())
        .unwrap()
        .unwrap();
    let shown = waiting.things[0].to_string();
    assert!(
        shown.contains(
            "no check has reported on pull request #1; the factory merges once one passes"
        ),
        "{shown}"
    );
    let first_asked = harness.clock.now();
    harness.clock.advance(EVERY);
    lane.ask_github();
    let no_check_since = || {
        let unlanded = lane::unlanded(&harness.store(), harness.clock.now()).unwrap();
        assert_eq!(unlanded.len(), 1);
        unlanded[0].no_check.as_ref().map(|no_check| no_check.since)
    };
    assert_eq!(no_check_since(), Some(first_asked));
    gh.checks_on_head(1, RUNNING_TEST);
    harness.clock.advance(EVERY);
    lane.ask_github();
    assert_eq!(no_check_since(), None);
    let shown = tracker::wait_of(&harness.sql(), id, harness.clock.now())
        .unwrap()
        .unwrap()
        .things[0]
        .to_string();
    assert!(
        shown.contains("checks on pull request #1 have not passed yet: test"),
        "{shown}"
    );
}

#[test]
fn a_run_that_waits_for_approval_starts_no_session_and_the_unit_lands_once_a_later_run_passed() {
    let run = |started: &str, conclusion: &str| {
        format!(
            r#"{{"__typename":"CheckRun","name":"test","workflowName":"ci","status":"COMPLETED","conclusion":"{conclusion}","startedAt":"{started}"}}"#
        )
    };
    let held = run("2026-01-02T03:04:05Z", "ACTION_REQUIRED");
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    gh.checks_on_head(1, &format!("[{held}]"));
    harness.clock.advance(EVERY);
    lane.ask_github();
    assert_eq!(
        unit(&harness, id).state,
        State::Waiting,
        "nothing is there to fix"
    );
    let shown = tracker::wait_of(&harness.sql(), id, harness.clock.now())
        .unwrap()
        .unwrap()
        .things[0]
        .to_string();
    assert!(
        shown.contains("waits until a person approves it"),
        "{shown}"
    );
    let passed = run("2026-01-02T04:04:05Z", "SUCCESS");
    gh.checks_on_head(1, &format!("[{passed},{held}]"));
    harness.clock.advance(EVERY);
    lane.ask_github();
    let settled = lane.work(Mode::Once);
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
}

#[test]
fn a_unit_waiting_on_its_pull_request_lands_while_new_claims_are_held_and_a_queued_one_waits() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let waiting = add(&harness, "factory");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    assert!(matches!(settled[0].ended, Err(Stop::Suspended { .. })));
    let queued = add(&harness, "factory");
    let give_up_at = harness.clock.now() + SignedDuration::from_hours(1);
    let hold =
        lane::ClaimHold::begin(&harness.state_dir, "a move", give_up_at, &*harness.clock).unwrap();
    assert!(lane.work(Mode::Once).is_empty(), "nothing new is claimed");
    gh.checks_on_head(1, PASSED_TEST);
    harness.clock.advance(EVERY);
    lane.ask_github();
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(
            &settled[..],
            [Settled {
                ended: Ok(Outcome::Landed(_)),
                ..
            }]
        ),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, waiting).state, State::Done);
    assert!(lane.work(Mode::Once).is_empty(), "nothing new is claimed");
    assert_eq!(unit(&harness, queued).state, State::Queued);
    drop(hold);
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    assert_eq!(
        claimed_at(&harness, queued),
        [harness.clock.now()],
        "a lane claims at its first look after the hold"
    );
}

#[test]
fn two_units_in_flight_land_during_a_hold_set_by_hand_and_only_what_was_started_is_claimed() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let waiting = add(&harness, "factory");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    assert!(matches!(settled[0].ended, Err(Stop::Suspended { .. })));
    let handed_back = add(&harness, "factory");
    let now = harness.clock.now();
    let mut store = harness.store();
    let run = tracker::Runs::new(&mut store)
        .up(
            &tracker::Up {
                lanes: Some(2),
                ..tracker::Up::default()
            },
            now,
        )
        .unwrap()
        .run
        .id;
    let mut tracker = Tracker::new(&mut store);
    let ttl = SignedDuration::from_mins(5);
    let claim = tracker.claim("lane-2", ttl, now).unwrap().unwrap();
    assert_eq!(claim.unit.id, handed_back);
    let queued = add(&harness, "factory");
    let acting = tracker::Acting::new("overseer-1", "a game").unwrap();
    lane::hold_by_hand(&harness.state_dir, run, &acting, None, now).unwrap();
    tracker
        .release(handed_back, claim.attempt, "its lane stopped", now)
        .unwrap();
    gh.checks_on_head(1, PASSED_TEST);
    harness.clock.advance(EVERY);
    lane.ask_github();
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, waiting).state, State::Done);
    harness.plan(SessionPlan::writes("second.txt", "more"));
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, handed_back).state, State::Waiting);
    gh.checks_on_head(2, PASSED_TEST);
    harness.clock.advance(EVERY);
    lane.ask_github();
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, handed_back).state, State::Done);
    assert!(lane.work(Mode::Once).is_empty(), "nothing new is claimed");
    assert_eq!(unit(&harness, queued).state, State::Queued);
    lane::go_on(&harness.state_dir, run, &acting, harness.clock.now()).unwrap();
    harness.plan(SessionPlan::writes("third.txt", "more"));
    lane.work(Mode::Once);
    assert_eq!(claimed_at(&harness, queued), [harness.clock.now()]);
}

fn green_and_waiting<'h>(harness: &'h Harness, gh: &'h FakeGh) -> (Lane<'h>, UnitId) {
    let lane = Lane::new(harness, gh);
    let id = add(harness, "factory");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    gh.checks_on_head(1, PASSED_TEST);
    (lane, id)
}

fn still_waits_unmerged(harness: &Harness, gh: &FakeGh, lane: &Lane<'_>, id: UnitId) -> String {
    let merges_before = gh.called("pr merge");
    harness.clock.advance(EVERY);
    lane.ask_github();
    assert_eq!(gh.called("pr merge"), merges_before, "{:?}", gh.calls());
    assert_eq!(unit(harness, id).state, State::Waiting);
    let said = answers_of_the_wait(harness, id);
    assert!(
        said.contains("still going"),
        "no lane resumes it yet: {said}"
    );
    said
}

fn lands_once_approved(harness: &Harness, gh: &FakeGh, lane: &Lane<'_>, id: UnitId) {
    gh.decides_on_reviews(1, "APPROVED");
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(harness, gh, id, &settled);
    assert_eq!(unit(harness, id).attempt, 1);
}

#[test]
fn a_green_pull_request_waits_for_the_review_its_branch_requires_and_lands_once_it_is_given() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let (lane, id) = green_and_waiting(&harness, &gh);
    gh.decides_on_reviews(1, "REVIEW_REQUIRED");
    gh.asks_for_reviews_by(1, "ada", "o/keepers");
    let said = still_waits_unmerged(&harness, &gh, &lane, id);
    let waits = "pull request #1 waits for an approving review by ada, o/keepers)";
    assert!(said.contains(waits), "{said}");
    let waiting = tracker::wait_of(&harness.sql(), id, harness.clock.now())
        .unwrap()
        .unwrap();
    assert!(waiting.waits_on_others());
    assert_eq!(waiting.people(), ["ada", "o/keepers"]);
    gh.reviewed_by(1, "passer-by", "APPROVED");
    let said = still_waits_unmerged(&harness, &gh, &lane, id);
    assert!(said.contains(waits), "{said}");
    lands_once_approved(&harness, &gh, &lane, id);
}

#[test]
fn a_person_merging_does_not_mean_the_signed_in_account_can_move_the_pull_request() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let waiting = || {
        still_waits_unmerged(&harness, &gh, &lane, id);
        tracker::wait_of(&harness.sql(), id, harness.clock.now())
            .unwrap()
            .unwrap()
    };
    gh.decides_on_reviews(1, "REVIEW_REQUIRED");
    std::fs::write(gh.pr(1).join("author"), "writer").unwrap();
    gh.asks_for_reviews_by(1, "colleague", "keeper");
    let others = waiting();
    assert_eq!(others.people(), ["colleague", "keeper"]);
    assert!(others.waits_on_others(), "a team slug is not a login");
    assert!(others.only_the_operator_moves().is_none());

    std::fs::write(
        gh.pr(1).join("review_requests"),
        r#"[{"login":"colleague"},{"login":"Keeper"},{"slug":"o/team"}]"#,
    )
    .unwrap();
    let you = waiting();
    assert_eq!(you.people(), ["colleague", "Keeper", "o/team"]);
    assert!(you.only_the_operator_moves().is_some());
    assert!(!you.waits_on_others());

    gh.viewer_has("READ");
    assert!(waiting().waits_on_others(), "read access cannot approve");
    gh.decides_on_reviews(1, "APPROVED");
    let merge = waiting();
    assert_eq!(merge.people(), ["anyone who may merge"]);
    assert!(merge.waits_on_others(), "read access cannot merge");
    assert!(merge.only_the_operator_moves().is_none());

    gh.viewer_has("MAINTAIN");
    assert!(waiting().only_the_operator_moves().is_some());
}

#[test]
fn a_review_requested_from_a_team_waits_on_its_members_who_can_approve() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let (lane, id) = green_and_waiting(&harness, &gh);
    gh.decides_on_reviews(1, "REVIEW_REQUIRED");
    let author = gh.pr(1).join("author");
    std::fs::write(&author, "writer").unwrap();
    let requests = gh.pr(1).join("review_requests");
    std::fs::write(&requests, r#"[{"slug":"o/keepers"}]"#).unwrap();
    let waiting = || {
        still_waits_unmerged(&harness, &gh, &lane, id);
        tracker::wait_of(&harness.sql(), id, harness.clock.now())
            .unwrap()
            .unwrap()
    };
    let teams = gh.state.join("viewer-teams");
    let elsewhere = r#"[{"organization":{"login":"another"},"slug":"keepers"}]"#;
    std::fs::write(&teams, elsewhere).unwrap();
    assert!(
        waiting().waits_on_others(),
        "the organization must match too"
    );

    let here = r#"[{"organization":{"login":"O"},"slug":"Keepers"}]"#;
    std::fs::write(&teams, format!("{elsewhere}\n{here}")).unwrap();
    let you = waiting();
    assert_eq!(you.people(), ["o/keepers"]);
    assert!(
        you.only_the_operator_moves().is_some(),
        "check every page of the viewer's memberships"
    );
    std::fs::write(&author, "Keeper").unwrap();
    let others = waiting();
    assert!(
        gh.called("pr view 1 --json reviewRequests,author") > 0,
        "ask GitHub for the pull request author alongside the requested reviewers"
    );
    assert_eq!(others.people(), ["o/keepers"]);
    assert!(
        others.waits_on_others() && others.only_the_operator_moves().is_none(),
        "a team member cannot approve their own pull request"
    );
    std::fs::write(&author, "writer").unwrap();
    std::fs::write(&requests, r#"[{"slug":"keepers"}]"#).unwrap();
    assert!(
        waiting().only_the_operator_moves().is_some(),
        "a bare slug belongs to the repository's organization"
    );

    std::fs::write(
        gh.state.join("refuse-viewer-teams"),
        "gh: permission denied",
    )
    .unwrap();
    let stale = waiting();
    let said = stale.things[0].to_string();
    assert!(
        said.contains("Could not read team membership") && said.contains("last successful check"),
        "{said}"
    );
    assert!(
        stale.only_the_operator_moves().is_some(),
        "keep the last known membership on error"
    );
    gh.viewer_has("READ");
    assert!(
        waiting().waits_on_others(),
        "team membership cannot grant approval with read access"
    );
}

#[test]
fn when_github_cannot_say_who_may_review_keep_the_last_answer() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let (lane, id) = green_and_waiting(&harness, &gh);
    gh.decides_on_reviews(1, "REVIEW_REQUIRED");
    gh.asks_for_reviews_by(1, "colleague", "o/keepers");
    still_waits_unmerged(&harness, &gh, &lane, id);
    gh.asks_for_reviews_by(1, "keeper", "o/team");
    gh.refuses_own_permission("gh: unavailable");
    let said = still_waits_unmerged(&harness, &gh, &lane, id);
    let waiting = tracker::wait_of(&harness.sql(), id, harness.clock.now())
        .unwrap()
        .unwrap();
    assert!(waiting.waits_on_others(), "{said}");
    assert_eq!(waiting.people(), ["colleague", "o/keepers"]);
    assert!(said.contains("colleague"), "{said}");
    assert!(
        said.contains(&format!("last successful check {EVERY:#} ago")),
        "{said}"
    );
}

#[test]
fn a_wait_for_a_review_says_so_when_nobody_is_asked_or_github_does_not_say_who() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let (lane, id) = green_and_waiting(&harness, &gh);
    gh.decides_on_reviews(1, "REVIEW_REQUIRED");
    let said = still_waits_unmerged(&harness, &gh, &lane, id);
    assert!(said.contains("GitHub names nobody"), "{said}");
    std::fs::write(gh.pr(1).join("review_requests"), "null").unwrap();
    let said = still_waits_unmerged(&harness, &gh, &lane, id);
    assert!(said.contains("whose could not be read"), "{said}");
    gh.checks_on_head(1, RUNNING_TEST);
    let said = still_waits_unmerged(&harness, &gh, &lane, id);
    assert!(said.contains("have not passed yet: test"), "{said}");
}

#[test]
fn an_approval_lost_right_before_the_merge_makes_the_unit_wait_again_and_not_give_up() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let (lane, id) = green_and_waiting(&harness, &gh);
    gh.decides_on_reviews(1, "APPROVED");
    let decision = gh.pr(1).join("review_decision");
    gh.hook_before(
        "pr-merge",
        &format!("printf REVIEW_REQUIRED > '{}'", decision.display()),
    );
    harness.clock.advance(EVERY);
    lane.ask_github();
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert_eq!(gh.called("pr merge"), 1);
    still_waits_unmerged(&harness, &gh, &lane, id);
    lands_once_approved(&harness, &gh, &lane, id);
    assert_eq!(gh.called("pr merge"), 2);
}

#[test]
fn a_fix_of_what_a_review_asked_for_waits_for_that_reviewer_before_it_lands() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let (lane, id) = green_and_waiting(&harness, &gh);
    gh.decides_on_reviews(1, "CHANGES_REQUESTED");
    gh.reviewed_by(1, "ada", "CHANGES_REQUESTED");
    harness.plan(SessionPlan::writes("notes.txt", "the reason"));
    harness.clock.advance(EVERY);
    lane.ask_github();
    lane.work(Mode::Once);
    gh.checks_on_head(1, PASSED_TEST);
    let said = still_waits_unmerged(&harness, &gh, &lane, id);
    assert!(
        said.contains("waits for an approving review by ada)"),
        "{said}"
    );
    assert_eq!(starts_of(&harness, "claude").len(), 2);
    lands_once_approved(&harness, &gh, &lane, id);
}

#[test]
fn a_pull_request_that_waits_for_a_review_is_not_counted_as_finished_and_not_landing() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let (lane, id) = green_and_waiting(&harness, &gh);
    let unlanded = || lane::unlanded(&harness.store(), harness.clock.now()).unwrap();
    assert_eq!(unlanded().len(), 1);
    gh.decides_on_reviews(1, "REVIEW_REQUIRED");
    still_waits_unmerged(&harness, &gh, &lane, id);
    assert_eq!(unlanded(), []);
    let away = gh.program.with_extension("away");
    std::fs::rename(&gh.program, &away).unwrap();
    harness.clock.advance(EVERY);
    lane.ask_github();
    assert!(answers_of_the_wait(&harness, id).contains("could not tell"));
    assert_eq!(
        unlanded(),
        [],
        "the last answer stands while GitHub is away"
    );
    std::fs::rename(&away, &gh.program).unwrap();
    gh.decides_on_reviews(1, "APPROVED");
    harness.clock.advance(EVERY);
    lane.ask_github();
    let approved = unlanded();
    assert!(approved[0].passed_at < harness.clock.now());
    assert_eq!(approved[0].could_land_since(), harness.clock.now());
}

#[test]
fn a_pull_request_that_turns_green_at_noon_lands_at_noon_though_the_run_claims_only_at_night() {
    let seven = "2026-12-01T07:00:00Z".parse().unwrap();
    let harness = Harness::at(seven);
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let up = tracker::Up {
        lanes: Some(1),
        hours: tracker::ClaimHours::Within("22:00-08:00".parse().unwrap()),
        ..tracker::Up::default()
    };
    tracker::Runs::new(&mut harness.store())
        .up(&up, seven)
        .unwrap();
    let waiting = add(&harness, "factory");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, waiting).state, State::Waiting);
    let queued = add(&harness, "factory");
    let noon: jiff::Timestamp = "2026-12-01T12:00:00Z".parse().unwrap();
    harness
        .clock
        .advance(noon.duration_since(harness.clock.now()));
    gh.checks_on_head(1, PASSED_TEST);
    lane.ask_github();
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, waiting).state, State::Done);
    let took = harness.clock.now().duration_since(noon);
    assert!(took < SignedDuration::from_mins(5), "{took:#} after noon");
    assert!(lane.work(Mode::Once).is_empty(), "nothing new is claimed");
    assert_eq!(unit(&harness, queued).state, State::Queued);
}
