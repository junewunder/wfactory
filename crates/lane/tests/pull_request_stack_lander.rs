#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/pull_requests.rs"]
mod pull_requests;
mod support;

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::time::Duration;

use jobs::JobId;
use lane::{
    BEING_CHECKED_FOR, BEING_CHECKED_REFS, Between, Clock, Cx, Gated, Merges, Mode, OWNER_PR_PROBE,
    Outcome, PR_PROBE, Programs, PullRequest, Repo, Resolver, STACK_FINDINGS,
    STACK_LANDER_PR_PROBE, STACK_LANDER_STATUS, Settled, StackLander, StackRound, Stop, Submitted,
    ToGate, WordsFrom,
};
use machines::unit::State;
use os::Observed;
use pull_requests::{
    EVERY, EXPECTED, EXPECTS, GATE_STATUS, Lane, add, answers_of_the_wait, effects,
    factory_rechecks_a_moved_base, fails_first_beside, fix_review, gated, holds_the_base,
    leaves_it_be, merges_called, on_pull_request, passes_the_gate, pull_request, says_conflicting,
    stack_lander_round, stacked, stacks, tells_apart, unit, waits_on,
};
use support::fake_gh::FakeGh;
use support::{GREETING, Harness, SessionPlan, prompt_of, quiet_crashes, starts_of};
use tracker::{Unit, UnitId};

fn waits_for_the_stack_lander(harness: &Harness, gh: &FakeGh, id: UnitId) {
    assert_eq!(unit(harness, id).state, State::Waiting);
    assert_eq!(
        waits_on(harness, id),
        on_pull_request(harness, id, STACK_LANDER_PR_PROBE, 1, &gh.head_of(1))
    );
}

fn lands_where_the_stack_did(harness: &Harness, gh: &FakeGh, lane: &Lane<'_>, id: UnitId) {
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::Once);
    let Ok(Outcome::Landed(landed)) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert_eq!(landed.commit(), gh.merge_commit(1));
    support::git(
        &harness.origin,
        &["merge-base", "--is-ancestor", landed.commit(), "main"],
    );
    let unit = unit(harness, id);
    assert_eq!((unit.state, unit.attempt), (State::Done, 1));
    assert_eq!(merges_called(gh), Vec::<String>::new());
    assert_eq!(gh.called("pr create"), 1, "{:?}", gh.calls());
}

#[test]
fn a_finished_unit_waits_for_the_stack_lander_and_not_the_owner_and_ends_landed_by_its_push() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    stacks(&harness, &gh);
    let lane = Lane {
        owner_program: stacked,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    waits_for_the_stack_lander(&harness, &gh, id);
    let waiting = tracker::wait_of(&harness.sql(), id, harness.clock.now())
        .unwrap()
        .unwrap();
    assert_eq!(waiting.only_the_operator_moves(), None);
    passes_the_gate(&gh);
    harness.clock.advance(EVERY);
    lane.ask_github();
    let why: String = harness
        .sql()
        .query_row(
            "SELECT why FROM probe WHERE name = ?1",
            [STACK_LANDER_PR_PROBE],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(why, "pull request #1 waits for the stack lander to land it");
    support::push_elsewhere(&harness.origin, "other.txt", "from main");
    let round = stack_lander_round(&harness, &gh);
    assert_eq!(round.landed[0].pull_requests, [1], "{round:?}");
    lands_where_the_stack_did(&harness, &gh, &lane, id);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
}

#[test]
fn approving_the_same_head_lets_the_stack_land_without_a_fix_session() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    stacks(&harness, &gh);
    let lane = Lane {
        owner_program: stacked,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    passes_the_gate(&gh);
    let head = gh.head_of(1);
    let reviews = serde_json::json!([
        {"id":"PRR_1", "author":{"login":"keeper"}, "state":"CHANGES_REQUESTED", "commit":{"oid":head}},
        {"id":"PRR_2", "author":{"login":"keeper"}, "state":"APPROVED", "commit":{"oid":head}}
    ]);
    std::fs::write(gh.pr(1).join("reviews"), reviews.to_string()).unwrap();
    gh.decides_on_reviews(1, "APPROVED");
    harness.clock.advance(EVERY);
    lane.ask_github();
    waits_for_the_stack_lander(&harness, &gh, id);
    let round = stack_lander_round(&harness, &gh);
    assert_eq!(round.landed.len(), 1, "land the approved head: {round:?}");
    lands_where_the_stack_did(&harness, &gh, &lane, id);
    assert_eq!(
        starts_of(&harness, "claude").len(),
        1,
        "skip the fix session"
    );
}

#[test]
fn a_unit_says_whose_review_the_stack_lander_waits_for_and_lands_with_the_first_stack_after_it() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    stacks(&harness, &gh);
    let lane = Lane {
        owner_program: stacked,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    passes_the_gate(&gh);
    gh.decides_on_reviews(1, "REVIEW_REQUIRED");
    gh.asks_for_reviews_by(1, "ada", "o/keepers");
    assert!(stack_lander_round(&harness, &gh).did_nothing());
    harness.clock.advance(EVERY);
    lane.ask_github();
    let said = answers_of_the_wait(&harness, id);
    assert!(
        said.contains("pull request #1 waits for an approving review by ada, o/keepers)"),
        "{said}"
    );
    waits_for_the_stack_lander(&harness, &gh, id);
    gh.decides_on_reviews(1, "APPROVED");
    assert_eq!(stack_lander_round(&harness, &gh).landed.len(), 1);
    lands_where_the_stack_did(&harness, &gh, &lane, id);
}

#[test]
fn a_pull_request_the_stack_lander_sent_back_is_fixed_on_the_branch_by_its_session_and_lands() {
    for words_from in [
        WordsFrom::Everyone,
        WordsFrom::SignedInAccount,
        WordsFrom::Nobody,
    ] {
        sent_back_then_fixed(words_from);
    }
}

fn sent_back_then_fixed(words_from: WordsFrom) {
    let harness = Harness::new();
    let gh = FakeGh {
        words_from,
        ..FakeGh::new(&harness)
    };
    stacks(&harness, &gh);
    let lane = Lane {
        owner_program: stacked,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    passes_the_gate(&gh);
    support::push_elsewhere(&harness.origin, "other.txt", "from main");
    support::push_elsewhere(&harness.origin, EXPECTED, "hello");
    let round = stack_lander_round(&harness, &gh);
    assert_eq!(round.sent_back, [1], "{round:?}");
    assert!(gh.calls().iter().any(|call| call.contains(&format!(
        "statuses/{opened} --silent -f state=failure -f context={STACK_LANDER_STATUS}"
    ))));
    harness.plan(SessionPlan::writes(EXPECTED, "hello, world"));
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let prompt = prompt_of(starts_of(&harness, "claude").last().unwrap());
    assert!(prompt.contains(STACK_FINDINGS), "{prompt}");
    assert!(
        prompt.contains(r#"expected the greeting "hello", found "hello, world""#),
        "{prompt}"
    );
    let fixed = gh.head_of(1);
    assert_ne!(fixed, opened);
    support::git(
        &harness.origin,
        &["merge-base", "--is-ancestor", "main", &fixed],
    );
    waits_for_the_stack_lander(&harness, &gh, id);
    passes_the_gate(&gh);
    let round = stack_lander_round(&harness, &gh);
    assert_eq!(round.landed[0].pull_requests, [1], "{round:?}");
    lands_where_the_stack_did(&harness, &gh, &lane, id);
}

fn stacked_and_reviewed(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let mut gate = support::greeting_checks();
    gate.push(support::check(EXPECTS, EXPECTS));
    match support::fix_and_gate_with(cx, unit, &gate)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                gate,
                review: Some(fix_review()),
                ..pull_request(Merges::StackLander)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

#[test]
fn a_sent_back_pull_request_the_base_alone_repairs_is_pushed_with_no_review() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    stacks(&harness, &gh);
    let lane = Lane {
        owner_program: stacked_and_reviewed,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    passes_the_gate(&gh);
    support::push_elsewhere(&harness.origin, EXPECTED, "hello");
    assert_eq!(stack_lander_round(&harness, &gh).sent_back, [1]);
    support::push_elsewhere(&harness.origin, EXPECTED, "hello, world");
    harness.plan(SessionPlan::says(Submitted::Done, "the base mends it"));
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    assert_ne!(gh.head_of(1), opened);
    assert_eq!(effects(&harness, "review"), 0);
    waits_for_the_stack_lander(&harness, &gh, id);
}

#[test]
fn a_sent_back_pull_request_whose_merge_failed_the_gate_by_chance_is_pushed_with_the_base_in_it() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    stacks(&harness, &gh);
    let lane = Lane {
        owner_program: stacked_and_reviewed,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    passes_the_gate(&gh);
    support::push_elsewhere(&harness.origin, EXPECTED, "hello");
    assert_eq!(stack_lander_round(&harness, &gh).sent_back, [1]);
    support::push_elsewhere(&harness.origin, EXPECTED, "hello, world");
    fails_first_beside(&harness, &gh, EXPECTS, EXPECTED, 1);
    harness.plan(leaves_it_be());
    harness.plan(leaves_it_be());
    harness.clock.advance(EVERY);
    let (_, capture) = support::captured(|| lane.work(Mode::Once));
    let head = gh.head_of(1);
    assert_ne!(head, opened);
    holds_the_base(&harness, &head);
    assert_eq!(effects(&harness, "review"), 0);
    waits_for_the_stack_lander(&harness, &gh, id);
    tells_apart(&capture, &[&head], &[]);
}

#[test]
fn an_unlanded_pull_request_keeps_its_first_pass_through_a_fix_and_ends_at_the_answer_not_the_resume()
 {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    stacks(&harness, &gh);
    let lane = Lane {
        owner_program: stacked,
        ..Lane::new(&harness, &gh)
    };
    let unlanded = || lane::unlanded(&harness.store(), harness.clock.now()).unwrap();
    let id = add(&harness, "owner");
    assert_eq!(unlanded(), []);
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = unlanded();
    assert_eq!(opened.len(), 1);
    assert_eq!((opened[0].unit, opened[0].pull_request), (id, 1));
    harness.clock.advance(EVERY);
    assert_eq!(unlanded(), opened, "nothing asked GitHub since");
    lane.ask_github();
    let asked = unlanded();
    assert_eq!(asked[0].passed_at, opened[0].passed_at);
    assert_eq!(asked[0].seen_unlanded_at, harness.clock.now());

    passes_the_gate(&gh);
    support::push_elsewhere(&harness.origin, EXPECTED, "hello");
    assert_eq!(stack_lander_round(&harness, &gh).sent_back, [1]);
    harness.clock.advance(EVERY);
    lane.ask_github();
    assert_eq!(unlanded(), [], "it was sent back for a fix");
    harness.plan(SessionPlan::writes(EXPECTED, "hello, world"));
    lane.work(Mode::Once);
    waits_for_the_stack_lander(&harness, &gh, id);
    assert_eq!(unlanded()[0].passed_at, opened[0].passed_at);
    assert!(unlanded()[0].waits_since > opened[0].waits_since);
    assert_eq!(
        unlanded()[0].sent_back,
        lane::SentBack(vec![lane::SentBackFor::FailedChecks {
            checks: vec![String::from(lane::STACK_LANDER_STATUS)]
        }])
    );

    passes_the_gate(&gh);
    stack_lander_round(&harness, &gh);
    harness.clock.advance(EVERY);
    lane.ask_github();
    assert_eq!(unit(&harness, id).state, State::Waiting);
    assert_eq!(unlanded(), [], "GitHub said it merged");
    lands_where_the_stack_did(&harness, &gh, &lane, id);
}

fn keeper_looks(harness: &Harness, run: tracker::RunId) -> Option<tracker::StalledLanding> {
    keeper_looks_through(harness, run, |keeper| keeper)
}

fn keeper_that_reads_the_base_looks(
    harness: &Harness,
    run: tracker::RunId,
) -> Option<tracker::StalledLanding> {
    keeper_looks_through(harness, run, |keeper| {
        keeper.landings_move(Repo::new(&harness.root))
    })
}

fn keeper_looks_through(
    harness: &Harness,
    run: tracker::RunId,
    given: impl for<'k> FnOnce(lane::Keeper<'k>) -> lane::Keeper<'k>,
) -> Option<tracker::StalledLanding> {
    let mut store = harness.store();
    let launch = |member: lane::Member, _: &tracker::Run| jobs::Request {
        merge_check: false,
        sandbox: None,
        command: vec![String::from("member"), member.to_string()],
        dir: harness.root.clone(),
        env: Default::default(),
        output_dir: harness.state_dir.join(lane::JOBS_DIR),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: Duration::from_secs(1),
        time_limit: None,
        tag: None,
    };
    given(lane::Keeper::new(
        &mut store,
        &*harness.os,
        &*harness.clock,
        &launch,
        support::first_build(),
        &support::installed_first_build,
    ))
    .keep(&mut || Ok(()))
    .unwrap();
    tracker::stalled_landing(store.sql().unwrap(), run).unwrap()
}

fn run_without_a_stack_lander(harness: &Harness) -> tracker::RunId {
    for member in ["member lane-1", "member lander"] {
        harness.check_ends(
            member,
            vec![Observed::Running {
                pid: 7,
                memory_in_use: None,
            }],
        );
    }
    tracker::Runs::new(&mut harness.store())
        .up(
            &tracker::Up {
                lanes: Some(1),
                ..tracker::Up::default()
            },
            harness.clock.now(),
        )
        .unwrap()
        .run
        .id
}

#[test]
fn landing_stalls_only_once_the_limit_has_passed_since_a_late_approval() {
    let harness = Harness::new();
    let run = run_without_a_stack_lander(&harness);
    let gh = FakeGh::new(&harness);
    stacks(&harness, &gh);
    let lane = Lane {
        owner_program: stacked,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    waits_for_the_stack_lander(&harness, &gh, id);
    passes_the_gate(&gh);
    gh.decides_on_reviews(1, "REVIEW_REQUIRED");
    lane.ask_github();
    harness.clock.advance(lane::LANDING_LIMIT * 2);
    lane.ask_github();
    assert_eq!(keeper_looks(&harness, run), None);
    assert_eq!(lane::not_over(&harness.store()).unwrap(), []);
    gh.decides_on_reviews(1, "APPROVED");
    harness.clock.advance(EVERY);
    lane.ask_github();
    assert_eq!(keeper_looks(&harness, run), None, "it was just approved");
    let approved = harness.clock.now();
    harness.clock.advance(lane::LANDING_LIMIT - EVERY);
    lane.ask_github();
    assert_eq!(keeper_looks(&harness, run), None);
    harness.clock.advance(EVERY);
    lane.ask_github();
    assert_eq!(keeper_looks(&harness, run).unwrap().since, approved);
}

#[test]
fn finished_work_whose_stack_lander_went_silent_stalls_landing_until_its_merge_is_seen() {
    let harness = Harness::new();
    let run = run_without_a_stack_lander(&harness);
    let gh = FakeGh::new(&harness);
    stacks(&harness, &gh);
    let lane = Lane {
        owner_program: stacked,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    waits_for_the_stack_lander(&harness, &gh, id);
    lane.ask_github();
    assert_eq!(keeper_looks(&harness, run), None);
    harness.clock.advance(lane::LANDING_LIMIT);
    assert_eq!(
        keeper_looks(&harness, run),
        None,
        "it may have landed while GitHub was not asked"
    );
    lane.ask_github();
    let stalled = keeper_looks(&harness, run).unwrap();
    assert!(stalled.says.contains("the oldest #1 "), "{stalled:?}");

    passes_the_gate(&gh);
    stack_lander_round(&harness, &gh);
    harness.clock.advance(EVERY);
    lane.ask_github();
    assert_eq!(keeper_looks(&harness, run), None);
    lands_where_the_stack_did(&harness, &gh, &lane, id);
}

fn another_factory_lands(harness: &Harness, file: &str) {
    support::push_elsewhere(&harness.origin, file, "from another factory");
    let fetched = std::process::Command::new("git")
        .args(["fetch", "-q", "origin"])
        .env(
            "GIT_COMMITTER_DATE",
            format!("@{} +0000", harness.clock.now().as_second()),
        )
        .current_dir(&harness.root)
        .status()
        .unwrap();
    assert!(fetched.success());
}

#[test]
fn another_factorys_landing_puts_off_and_ends_a_stall_and_a_base_that_stands_still_does_not() {
    let harness = Harness::new();
    let run = run_without_a_stack_lander(&harness);
    let gh = FakeGh::new(&harness);
    stacks(&harness, &gh);
    let lane = Lane {
        owner_program: stacked,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    waits_for_the_stack_lander(&harness, &gh, id);
    let looks_after = |time: jiff::SignedDuration| {
        harness.clock.advance(time);
        lane.ask_github();
        keeper_that_reads_the_base_looks(&harness, run)
    };

    let before_the_alarm = jiff::SignedDuration::from_mins(16);
    let until_it_lands = lane::LANDING_LIMIT - before_the_alarm;
    assert_eq!(looks_after(until_it_lands), None);
    another_factory_lands(&harness, "first.txt");
    let landed = harness.clock.now();
    assert_eq!(looks_after(before_the_alarm), None, "one landed since");
    assert_eq!(looks_after(until_it_lands - EVERY), None);
    let stalled = looks_after(EVERY).expect("nothing landed for the whole limit");
    assert_eq!(stalled.since, landed);
    assert_eq!(looks_after(EVERY), Some(stalled));

    another_factory_lands(&harness, "second.txt");
    assert_eq!(looks_after(EVERY), None, "landing goes on");
    let stalled = looks_after(lane::LANDING_LIMIT).expect("it stalls anew");
    assert!(stalled.since > landed);
}

#[test]
fn landing_that_never_moved_the_base_stalls_once_a_pull_request_waited_for_the_whole_limit() {
    let harness = Harness::new();
    let run = run_without_a_stack_lander(&harness);
    let gh = FakeGh::new(&harness);
    stacks(&harness, &gh);
    let lane = Lane {
        owner_program: stacked,
        ..Lane::new(&harness, &gh)
    };
    add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let handed_over = harness.clock.now();
    harness.clock.advance(lane::LANDING_LIMIT);
    lane.ask_github();
    let stalled = keeper_that_reads_the_base_looks(&harness, run).unwrap();
    assert_eq!(stalled.since, handed_over);
}

#[test]
fn a_pull_request_that_conflicts_after_a_stack_landed_goes_to_its_session() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    stacks(&harness, &gh);
    let lane = Lane {
        owner_program: stacked,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    passes_the_gate(&gh);
    support::push_elsewhere(&harness.origin, GREETING, "hey");
    assert!(stack_lander_round(&harness, &gh).landed.is_empty());
    harness.plan(SessionPlan::done("hello, world"));
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let prompt = prompt_of(starts_of(&harness, "claude").last().unwrap());
    assert!(prompt.contains(lane::CONFLICT_FINDINGS), "{prompt}");
    waits_for_the_stack_lander(&harness, &gh, id);
    passes_the_gate(&gh);
    stack_lander_round(&harness, &gh);
    lands_where_the_stack_did(&harness, &gh, &lane, id);
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
}

fn waits_with_a_conflict_the_stack_lander_can_settle<'h>(
    harness: &'h Harness,
    gh: &'h FakeGh,
) -> (Lane<'h>, UnitId) {
    stacks(harness, gh);
    let lane = Lane {
        owner_program: stacked,
        ..Lane::new(harness, gh)
    };
    let id = add(harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    waits_for_the_stack_lander(harness, gh, id);
    passes_the_gate(gh);
    support::push_elsewhere(&harness.origin, GREETING, "hey");
    std::fs::write(gh.pr(1).join("mergeable"), "UNKNOWN").unwrap();
    (lane, id)
}

fn keeps_the_pull_requests_side(tree: &Path, files: &[String]) -> Result<(), String> {
    for file in files {
        support::git(tree, &["checkout", "--ours", "--", file]);
        support::git(tree, &["add", "--", file]);
    }
    Ok(())
}

fn round_that_settles(
    harness: &Harness,
    gh: &FakeGh,
    gate: &mut dyn FnMut() -> Gated,
) -> StackRound {
    gh.notices_pushed_merges();
    let settles = Resolver::new("greeting", [GREETING], keeps_the_pull_requests_side).unwrap();
    StackLander::new(
        gh.shared(),
        Repo::new(&harness.root),
        &harness.state_dir,
        GATE_STATUS,
    )
    .resolve_with(vec![settles])
    .round(&mut |_: &ToGate<'_>| Ok::<_, lane::Error>(gate()))
    .unwrap()
}

fn still_waits_after_looking(harness: &Harness, lane: &Lane<'_>, id: UnitId) {
    quiet_crashes();
    let looks = Cell::new(0);
    let ended = catch_unwind(AssertUnwindSafe(|| {
        lane.work_with(Mode::Once, harness.clock.as_ref(), &|_| {
            looks.set(looks.get() + 1);
            if looks.get() > 3 {
                std::panic::panic_any("the lane is ended while its unit waits");
            }
            Between::NothingDue
        })
        .map(|settled| settled.len())
    }));
    assert!(ended.is_err(), "the lane took the unit up: {ended:?}");
    waits_and_started_no_other_session(harness, id);
}

fn waits_and_started_no_other_session(harness: &Harness, id: UnitId) {
    assert_eq!(unit(harness, id).state, State::Waiting);
    assert_eq!(starts_of(harness, "claude").len(), 1);
}

fn github_says_it_conflicts(gh: &FakeGh) {
    std::fs::write(gh.pr(1).join("mergeable"), "CONFLICTING").unwrap();
}

#[test]
fn a_conflict_settled_in_a_stack_lands_with_one_check_and_no_push_from_the_lane() {
    for start in support::long_ago_and_far_ahead() {
        a_settled_conflict_lands_from(start);
    }
}

fn a_settled_conflict_lands_from(start: jiff::Timestamp) {
    let harness = Harness::at(start);
    let gh = FakeGh::new(&harness);
    let (lane, id) = waits_with_a_conflict_the_stack_lander_can_settle(&harness, &gh);
    let head = gh.head_of(1);
    let mut gates = 0;
    let round = round_that_settles(&harness, &gh, &mut || {
        gates += 1;
        github_says_it_conflicts(&gh);
        still_waits_after_looking(&harness, &lane, id);
        let why: String = harness
            .sql()
            .query_row(
                "SELECT why FROM probe WHERE name = ?1",
                [STACK_LANDER_PR_PROBE],
                |row| row.get(0),
            )
            .unwrap();
        assert!(why.contains("the stack lander has it in hand"), "{why}");
        Gated::Passed { job: JobId(1) }
    });
    assert_eq!(round.landed[0].pull_requests, [1], "{round:?}");
    assert_eq!((gates, gh.head_of(1)), (1, head));
    lands_where_the_stack_did(&harness, &gh, &lane, id);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
}

fn resumes_for_the_conflict(harness: &Harness, lane: &Lane<'_>) {
    assert_eq!(starts_of(harness, "claude").len(), 1);
    harness.plan(SessionPlan::done("hello, world"));
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let starts = starts_of(harness, "claude");
    assert_eq!(starts.len(), 2);
    let prompt = prompt_of(starts.last().unwrap());
    assert!(prompt.contains(lane::CONFLICT_FINDINGS), "{prompt}");
    assert!(prompt.contains(GREETING), "{prompt}");
}

#[test]
fn a_conflict_goes_to_the_lane_once_the_check_of_its_stack_ended_without_landing_it() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let (lane, id) = waits_with_a_conflict_the_stack_lander_can_settle(&harness, &gh);
    round_that_settles(&harness, &gh, &mut || {
        github_says_it_conflicts(&gh);
        still_waits_after_looking(&harness, &lane, id);
        Gated::Stopped {
            why: String::from("its run is closed"),
        }
    });
    resumes_for_the_conflict(&harness, &lane);
}

#[test]
fn a_conflict_goes_to_the_lane_once_what_a_dead_stack_lander_said_has_run_out() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let (lane, id) = waits_with_a_conflict_the_stack_lander_can_settle(&harness, &gh);
    quiet_crashes();
    let died = catch_unwind(AssertUnwindSafe(|| {
        round_that_settles(&harness, &gh, &mut || {
            std::panic::panic_any("the machine died")
        })
    }));
    assert!(died.is_err());
    github_says_it_conflicts(&gh);
    still_waits_after_looking(&harness, &lane, id);
    let of_origin = |args: &[&str]| support::git(&harness.origin, args);
    let said = of_origin(&["for-each-ref", "--format=%(refname)", BEING_CHECKED_REFS]);
    of_origin(&["update-ref", "-d", &said]);
    let (head, _) = said.rsplit_once('/').unwrap();
    of_origin(&["update-ref", &format!("{head}/1"), &gh.head_of(1)]);
    resumes_for_the_conflict(&harness, &lane);
}

fn says_it_settles_conflicts_until(harness: &Harness, until: jiff::Timestamp) -> String {
    let said = format!(
        "{BEING_CHECKED_REFS}main/{}/{}",
        lane::SETTLES_CONFLICTS,
        until.as_second()
    );
    support::git(&harness.origin, &["update-ref", &said, "main"]);
    said
}

#[test]
fn a_conflict_waits_while_a_stack_lander_settles_conflicts_and_goes_to_the_lane_once_it_is_left() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let (lane, id) = waits_with_a_conflict_the_stack_lander_can_settle(&harness, &gh);
    says_it_settles_conflicts_until(&harness, jiff::Timestamp::MAX);
    github_says_it_conflicts(&gh);
    still_waits_after_looking(&harness, &lane, id);
    let head = gh.head_of(1);
    let left = format!("{BEING_CHECKED_REFS}main/{}/{head}", lane::LEFT_TO_ITS_LANE);
    support::git(&harness.origin, &["update-ref", &left, &head]);
    resumes_for_the_conflict(&harness, &lane);
}

#[test]
fn a_conflict_goes_to_the_lane_once_what_a_dead_settler_said_has_run_out() {
    assert!(
        BEING_CHECKED_FOR <= jiff::SignedDuration::from_mins(15),
        "A conflict must reach its lane at most 15 minutes after the stack lander that said it settles them died"
    );
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let (lane, id) = waits_with_a_conflict_the_stack_lander_can_settle(&harness, &gh);
    let said = says_it_settles_conflicts_until(&harness, jiff::Timestamp::MAX);
    github_says_it_conflicts(&gh);
    still_waits_after_looking(&harness, &lane, id);
    support::git(&harness.origin, &["update-ref", "-d", &said]);
    says_it_settles_conflicts_until(&harness, jiff::Timestamp::UNIX_EPOCH);
    resumes_for_the_conflict(&harness, &lane);
}

#[test]
fn a_failed_check_reaches_the_lane_though_its_pull_request_conflicts_too() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let (lane, _) = waits_with_a_conflict_the_stack_lander_can_settle(&harness, &gh);
    says_it_settles_conflicts_until(&harness, jiff::Timestamp::MAX);
    gh.has_status(&gh.head_of(1), lane::STACK_LANDER_STATUS, "failure");
    github_says_it_conflicts(&gh);
    harness.plan(SessionPlan::done("hello, world"));
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    assert_eq!(starts_of(&harness, "claude").len(), 2);
}

#[test]
fn a_unit_told_of_a_conflict_before_its_stack_was_checked_waits_for_that_check() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let (lane, id) = waits_with_a_conflict_the_stack_lander_can_settle(&harness, &gh);
    github_says_it_conflicts(&gh);
    harness.clock.advance(EVERY);
    lane.ask_github();
    std::fs::write(gh.pr(1).join("mergeable"), "UNKNOWN").unwrap();
    let head = gh.head_of(1);
    round_that_settles(&harness, &gh, &mut || {
        github_says_it_conflicts(&gh);
        lane.work(Mode::Once);
        waits_and_started_no_other_session(&harness, id);
        still_waits_after_looking(&harness, &lane, id);
        Gated::Passed { job: JobId(1) }
    });
    assert_eq!(gh.head_of(1), head);
    lands_where_the_stack_did(&harness, &gh, &lane, id);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
}

fn on_the_build_before_stacks<'h>(harness: &'h Harness, gh: &'h FakeGh) -> Lane<'h> {
    stacks(harness, gh);
    Lane {
        owner_program: factory_rechecks_a_moved_base,
        ..Lane::new(harness, gh)
    }
}

fn on_the_build_with_stacks<'h>(harness: &'h Harness, gh: &'h FakeGh) -> Lane<'h> {
    Lane {
        build: support::next_build(),
        owner_program: stacked,
        ..Lane::new(harness, gh)
    }
}

fn as_a_build_before_the_look_journaled_it(harness: &Harness) {
    let sql = harness.sql();
    let looks: Vec<i64> = sql
        .prepare(
            "SELECT seq FROM effect WHERE kind = 'pull_request_merged_already' ORDER BY seq DESC",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for look in looks {
        sql.execute("DELETE FROM effect WHERE seq = ?1", [look])
            .unwrap();
        sql.execute("UPDATE effect SET seq = seq - 1 WHERE seq > ?1", [look])
            .unwrap();
    }
}

fn foretold_to_carry_on(harness: &Harness) {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.build = support::next_build().into();
    setup.settings.probes = [PR_PROBE, OWNER_PR_PROBE, STACK_LANDER_PR_PROBE]
        .map(String::from)
        .into();
    let programs = Programs::new().with("owner", stacked);
    let previews = lane::preview(&mut setup, &programs, lane::serial).unwrap();
    assert!(
        matches!(
            previews[..],
            [lane::Preview {
                fate: lane::Fate::CarriesOn { .. },
                ..
            }]
        ),
        "{previews:?}"
    );
}

fn carried_onto_the_stack_lander(harness: &Harness, gh: &FakeGh, id: UnitId) {
    foretold_to_carry_on(harness);
    let next = on_the_build_with_stacks(harness, gh);
    harness.clock.advance(EVERY);
    let settled = next.work(Mode::Once);
    assert!(
        matches!(settled.last().unwrap().ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    waits_for_the_stack_lander(harness, gh, id);
    passes_the_gate(gh);
    let calls = merges_called(gh);
    stack_lander_round(harness, gh);
    harness.clock.advance(EVERY);
    let settled = next.work(Mode::Once);
    let Ok(Outcome::Landed(landed)) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert_eq!(landed.commit(), gh.merge_commit(1));
    assert_eq!(unit(harness, id).attempt, 1);
    assert_eq!(merges_called(gh), calls, "the new build merges nothing");
    assert_eq!(starts_of(harness, "claude").len(), 1);
    assert_eq!(gh.called("pr create"), 1);
}

#[test]
fn an_attempt_waiting_for_its_checks_on_the_old_build_goes_on_to_the_stack_lander() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    on_the_build_before_stacks(&harness, &gh).work(Mode::Once);
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, PR_PROBE, 1, &gh.head_of(1))
    );
    passes_the_gate(&gh);
    carried_onto_the_stack_lander(&harness, &gh, id);
}

#[test]
fn an_attempt_the_old_build_rechecked_on_a_moved_base_goes_on_to_the_stack_lander() {
    for before_the_look in [true, false] {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let before = on_the_build_before_stacks(&harness, &gh);
        let id = add(&harness, "owner");
        harness.plan(SessionPlan::done("hello, world"));
        before.work(Mode::Once);
        let opened = gh.head_of(1);
        passes_the_gate(&gh);
        support::push_elsewhere(&harness.origin, "other.txt", "from main");
        harness.clock.advance(EVERY);
        before.work(Mode::Once);
        assert_ne!(gh.head_of(1), opened);
        assert_eq!(effects(&harness, lane::BASE_SYNC_STEP), 1);
        passes_the_gate(&gh);
        if before_the_look {
            as_a_build_before_the_look_journaled_it(&harness);
        }
        carried_onto_the_stack_lander(&harness, &gh, id);
        assert_eq!(effects(&harness, lane::BASE_SYNC_STEP), 1);
    }
}

fn killed_as_it_merges(harness: &Harness, gh: &FakeGh, id: UnitId) {
    let before = on_the_build_before_stacks(harness, gh);
    harness.plan(SessionPlan::done("hello, world"));
    before.work(Mode::Once);
    passes_the_gate(gh);
    harness.clock.advance(EVERY);
    assert!(support::killed_after(
        |command| command.starts_with("pr merge"),
        || {
            before.work(Mode::Once);
        }
    ));
    assert_eq!(merges_called(gh).len(), 1);
    assert_eq!(unit(harness, id).attempt, 1);
}

#[test]
fn an_attempt_killed_while_the_old_build_merged_ends_landed_on_the_new_one() {
    for before_the_look in [true, false] {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let id = add(&harness, "owner");
        killed_as_it_merges(&harness, &gh, id);
        if before_the_look {
            as_a_build_before_the_look_journaled_it(&harness);
        }
        foretold_to_carry_on(&harness);
        let settled = on_the_build_with_stacks(&harness, &gh).work(Mode::Once);
        let Ok(Outcome::Landed(landed)) = &settled.last().unwrap().ended else {
            panic!("{settled:?}");
        };
        assert_eq!(landed.commit(), gh.merge_commit(1));
        assert_eq!(unit(&harness, id).attempt, 1);
        assert_eq!(merges_called(&gh).len(), 1);
    }
}

#[test]
fn an_attempt_killed_as_the_old_build_asked_for_a_merge_that_did_not_happen_goes_on_to_the_stack_lander()
 {
    for before_the_look in [true, false] {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        std::fs::write(gh.state.join("queue_merge"), "").unwrap();
        let id = add(&harness, "owner");
        killed_as_it_merges(&harness, &gh, id);
        if before_the_look {
            as_a_build_before_the_look_journaled_it(&harness);
        }
        carried_onto_the_stack_lander(&harness, &gh, id);
    }
}

fn landed_with_no_more_work(harness: &Harness, gh: &FakeGh, settled: &[Settled], gated: &[String]) {
    let Ok(Outcome::Landed(landed)) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert_eq!(landed.commit(), gh.merge_commit(1));
    assert_eq!(self::gated(harness, EXPECTS), gated);
    assert_eq!(starts_of(harness, "claude").len(), 1);
    assert_eq!(merges_called(gh), Vec::<String>::new());
}

#[test]
fn a_unit_told_its_checks_passed_before_its_pull_request_was_merged_syncs_and_gates_nothing() {
    for new_build in [false, true] {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let before = on_the_build_before_stacks(&harness, &gh);
        add(&harness, "owner");
        harness.plan(SessionPlan::done("hello, world"));
        before.work(Mode::Once);
        let gated = gated(&harness, EXPECTS);
        passes_the_gate(&gh);
        harness.clock.advance(EVERY);
        before.ask_github();
        support::push_elsewhere(&harness.origin, "other.txt", "from main");
        stack_lander_round(&harness, &gh);
        support::push_elsewhere(&harness.origin, "more.txt", "from main");
        let lane = if new_build {
            on_the_build_with_stacks(&harness, &gh)
        } else {
            before
        };
        let mut settled = lane.work(Mode::Once);
        if new_build {
            harness.clock.advance(EVERY);
            settled = lane.work(Mode::Once);
        }
        landed_with_no_more_work(&harness, &gh, &settled, &gated);
        assert_eq!(effects(&harness, lane::BASE_SYNC_STEP), 0);
    }
}

#[test]
fn a_unit_killed_after_it_merged_the_moved_base_in_gates_nothing_once_its_pull_request_is_merged() {
    for before_the_look in [true, false] {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let before = on_the_build_before_stacks(&harness, &gh);
        add(&harness, "owner");
        harness.plan(SessionPlan::done("hello, world"));
        before.work(Mode::Once);
        let gated = gated(&harness, EXPECTS);
        passes_the_gate(&gh);
        support::push_elsewhere(&harness.origin, "other.txt", "from main");
        harness.clock.advance(EVERY);
        let at_the_sync = gh.head_of(1);
        assert!(support::killed_after(
            |command| command.starts_with("push -q") && command.contains(":refs/heads/"),
            || {
                before.work(Mode::Once);
            }
        ));
        assert_eq!(effects(&harness, lane::BASE_SYNC_STEP), 1);
        assert_ne!(gh.head_of(1), at_the_sync);
        if before_the_look {
            as_a_build_before_the_look_journaled_it(&harness);
        }
        passes_the_gate(&gh);
        stack_lander_round(&harness, &gh);
        let settled = on_the_build_with_stacks(&harness, &gh).work(Mode::Once);
        landed_with_no_more_work(&harness, &gh, &settled, &gated);
    }
}

#[test]
fn a_unit_told_of_a_conflict_before_its_pull_request_was_merged_starts_no_session() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    stacks(&harness, &gh);
    let lane = Lane {
        owner_program: stacked,
        ..Lane::new(&harness, &gh)
    };
    add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let gated = gated(&harness, EXPECTS);
    passes_the_gate(&gh);
    says_conflicting(&gh, 1);
    harness.clock.advance(EVERY);
    lane.ask_github();
    std::fs::remove_file(gh.pr(1).join("mergeable")).unwrap();
    stack_lander_round(&harness, &gh);
    let settled = lane.work(Mode::Once);
    landed_with_no_more_work(&harness, &gh, &settled, &gated);
}
