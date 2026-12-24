#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/pull_requests.rs"]
mod pull_requests;
mod support;

use std::sync::{Arc, Mutex};

use jiff::SignedDuration;
use lane::{
    Clock, Cx, MergedFiles, Merges, Mode, OWNER_PR_PROBE, Outcome, PR_PROBE, PullRequest, Resolver,
    Stop,
};
use machines::unit::State;
use pull_requests::{
    CONFLICT_ROUNDS, EVERY, FAILED_TEST, LIST, Lane, NO_BREAKS, PASSED_TEST, add, factory_resolves,
    gated, landed_alone, landed_files, lands_with_resolvers, no_breaks_check, on_pull_request,
    pull_request, resolver_runs, says_conflicting, stuck_on, unit, waits_on, writes_the_list,
};
use support::fake_gh::FakeGh;
use support::{GREETING, Harness, SessionPlan, fix_and_gate, prompt_of, starts_of};
use tracker::{Cause, Probes, Unit};

#[test]
fn a_conflict_is_merged_with_the_branch_by_a_session_and_pushed() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    support::push_elsewhere(&harness.origin, GREETING, "hi");
    harness.plan(SessionPlan::done("hello, world"));
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(settled.last().unwrap().ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    let head = gh.head_of(1);
    assert_eq!(
        support::git(
            &harness.origin,
            &["merge-base", "--is-ancestor", "main", &head]
        ),
        ""
    );
    assert_eq!(
        support::git(&harness.origin, &["show", &format!("{head}:{GREETING}")]),
        "hello, world"
    );
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, OWNER_PR_PROBE, 1, &head)
    );
    let prompt = prompt_of(starts_of(&harness, "claude").last().unwrap());
    assert!(prompt.contains(lane::CONFLICT_FINDINGS), "{prompt}");
    assert!(prompt.contains(&format!("- {GREETING}")), "{prompt}");
}

#[test]
fn a_conflict_session_is_told_the_base_commits_that_changed_the_file_and_no_others() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    let own = support::git(
        &harness.origin,
        &["log", "-1", "--format=%s", &gh.head_of(1)],
    );
    support::push_elsewhere(&harness.origin, "other.txt", "from main");
    support::push_elsewhere(&harness.origin, GREETING, "hi");
    harness.plan(SessionPlan::done("hello, world"));
    harness.clock.advance(EVERY);
    lane.work(Mode::UntilEmpty);
    let sessions = starts_of(&harness, "claude");
    assert_eq!(sessions.len(), 2);
    let prompt = prompt_of(&sessions[1]);
    assert!(
        prompt.contains(&format!("elsewhere: {GREETING}")),
        "{prompt}"
    );
    assert!(!prompt.contains("elsewhere: other.txt"), "{prompt}");
    assert!(!own.is_empty());
    assert!(!prompt.contains(&own), "{prompt}");
    assert!(!prompt.contains("seed"), "{prompt}");
    assert!(!prompt.contains("left out"), "{prompt}");
}

#[test]
fn a_conflict_session_is_told_the_newest_base_commits_up_to_the_bound_and_how_many_were_left_out() {
    const PUSHED: usize = 30;
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    support::push_elsewhere(&harness.origin, "other.txt", "from main");
    let elsewhere = harness.origin.with_file_name("elsewhere");
    for n in 1..=PUSHED {
        std::fs::write(elsewhere.join(GREETING), format!("hi {n}")).unwrap();
        let subject = format!("greet in way {n}.");
        let body = format!("because of reason {n}.");
        support::git(
            &elsewhere,
            &["commit", "-q", "-a", "-m", &subject, "-m", &body],
        );
    }
    support::git(&elsewhere, &["push", "-q", "origin", "main"]);
    harness.plan(SessionPlan::done("hello, world"));
    harness.clock.advance(EVERY);
    lane.work(Mode::UntilEmpty);
    let prompt = prompt_of(starts_of(&harness, "claude").last().unwrap());
    let told = |start: &str| -> Vec<usize> {
        prompt
            .lines()
            .filter_map(|line| line.split_once(start)?.1.strip_suffix('.')?.parse().ok())
            .collect()
    };
    let newest: Vec<usize> = (1..=PUSHED)
        .rev()
        .take(lane::BASE_COMMITS_PER_FILE)
        .collect();
    assert_eq!(told("greet in way "), newest, "{prompt}");
    assert_eq!(told("because of reason "), newest, "{prompt}");
    let left_out = PUSHED - lane::BASE_COMMITS_PER_FILE;
    assert!(
        prompt.contains(&format!("older commits left out: {left_out}")),
        "{prompt}"
    );
}

#[test]
fn a_merge_github_refuses_because_the_base_moved_into_a_conflict_lands_after_one_sync() {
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
    std::fs::write(elsewhere.join(GREETING), "hi").unwrap();
    support::git(&elsewhere, &["commit", "-q", "-am", "elsewhere: greeting"]);
    gh.hook_before(
        "pr-merge",
        &format!("git -C '{}' push -q origin main", elsewhere.display()),
    );
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::UntilEmpty);
    assert!(gh.ran_hook_before("pr-merge"));
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(landed_files(&settled), Some(MergedFiles::SameAsGated));
    assert_eq!(gh.called("pr merge"), 2, "{:?}", gh.calls());
    let sessions = starts_of(&harness, "claude");
    assert_eq!(sessions.len(), 2);
    let prompt = prompt_of(sessions.last().unwrap());
    assert!(prompt.contains(lane::CONFLICT_FINDINGS), "{prompt}");
    assert!(prompt.contains(&format!("- {GREETING}")), "{prompt}");
    let landed = gh.merge_commit(1);
    assert_eq!(
        support::git(&harness.origin, &["show", &format!("{landed}:{GREETING}")]),
        "hello, world"
    );
}

fn base_moves_into_a_conflict_at_each_merge(harness: &Harness, gh: &FakeGh, laps: u32) {
    base_moves_into_a_conflict_in(harness, gh, GREETING, laps);
}

fn base_moves_into_a_conflict_in(harness: &Harness, gh: &FakeGh, file: &str, laps: u32) {
    let elsewhere = harness.origin.with_file_name("elsewhere");
    if !elsewhere.exists() {
        support::git(
            harness.origin.parent().unwrap(),
            &["clone", "-q", harness.origin.to_str().unwrap(), "elsewhere"],
        );
    }
    let counted = gh.state.join("base-moves");
    gh.hook_before(
        "pr-merge",
        &format!(
            r#"moved=$(cat '{counted}' 2>/dev/null || echo 0)
[ "$moved" -ge {laps} ] && exit 0
moved=$((moved + 1))
echo "$moved" > '{counted}'
cd '{elsewhere}'
git pull -q --rebase
printf 'moved %s' "$moved" > '{file}'
git add '{file}'
git -c user.name=test -c user.email=test@localhost -c commit.gpgsign=false commit -q -am "elsewhere: move $moved"
git push -q origin main
cp "$0" "${{0%.ran}}""#,
            counted = counted.display(),
            elsewhere = elsewhere.display(),
        ),
    );
}

fn base_moves(gh: &FakeGh) -> u32 {
    std::fs::read_to_string(gh.state.join("base-moves"))
        .map(|moved| moved.trim().parse().unwrap())
        .unwrap_or(0)
}

#[test]
fn a_pull_request_the_base_moves_into_a_conflict_after_four_gate_passes_lands_once_the_base_holds_still()
 {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    support::push_elsewhere(&harness.origin, GREETING, "moved before the probe");
    base_moves_into_a_conflict_at_each_merge(&harness, &gh, CONFLICT_ROUNDS - 1);
    for _ in 0..CONFLICT_ROUNDS {
        harness.plan(SessionPlan::done("hello, world"));
    }
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(base_moves(&gh), CONFLICT_ROUNDS - 1);
    assert_eq!(
        gh.called("pr merge"),
        CONFLICT_ROUNDS as usize,
        "{:?}",
        gh.calls()
    );
    let sessions = starts_of(&harness, "claude");
    assert_eq!(sessions.len(), 1 + CONFLICT_ROUNDS as usize);
    for fix in &sessions[1..] {
        let prompt = prompt_of(fix);
        assert!(prompt.contains(lane::CONFLICT_FINDINGS), "{prompt}");
    }
    assert_eq!(
        gated(&harness, "greeting").len(),
        1 + CONFLICT_ROUNDS as usize
    );
    let landed = gh.merge_commit(1);
    assert_eq!(
        support::git(&harness.origin, &["show", &format!("{landed}:{GREETING}")]),
        "hello, world"
    );
}

#[test]
fn a_pull_request_the_base_keeps_moving_into_a_conflict_goes_stuck_after_its_conflict_rounds() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    base_moves_into_a_conflict_at_each_merge(&harness, &gh, u32::MAX);
    for _ in 0..=CONFLICT_ROUNDS {
        harness.plan(SessionPlan::done("hello, world"));
    }
    let settled = lane.work(Mode::UntilEmpty);
    let (last, earlier) = settled.split_last().unwrap();
    let Ok(Outcome::Cant { why }) = &last.ended else {
        panic!("{settled:?}");
    };
    assert!(
        why.contains(&format!(
            "still conflicts with main after merging it in {CONFLICT_ROUNDS} times"
        )),
        "{why}"
    );
    assert!(
        earlier
            .iter()
            .all(|waited| matches!(waited.ended, Err(Stop::Suspended { .. }))),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, id).state, State::Stuck);
    assert_eq!(stuck_on(&harness, id), Cause::ConflictRounds);
    assert_eq!(base_moves(&gh), CONFLICT_ROUNDS + 1);
    assert_eq!(
        starts_of(&harness, "claude").len(),
        1 + CONFLICT_ROUNDS as usize
    );
    let told: Vec<_> = tracker::news(
        harness.store().sql().unwrap(),
        tracker::Cursor::START,
        harness.clock.now() + tracker::SETTLED_AFTER + SignedDuration::from_secs(1),
        lane::USAGE_LIMIT_ENDED,
    )
    .unwrap()
    .items
    .into_iter()
    .filter(|item| item.kind == tracker::NewsKind::ConflictsAgain)
    .map(|item| (item.pull_request, item.files))
    .collect();
    assert_eq!(
        told,
        [(Some(1), Some(vec![String::from(GREETING)]))],
        "told at the second conflict and never again"
    );
}

#[test]
fn findings_after_a_conflict_still_use_up_the_fix_rounds() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    base_moves_into_a_conflict_at_each_merge(&harness, &gh, u32::MAX);
    harness.plan(SessionPlan::done("hello, world"));
    for round in 1..=3 {
        harness.plan(SessionPlan::done("merged, but wrong"));
        harness.plan(SessionPlan {
            writes: vec![(String::from("notes.txt"), format!("fix {round}"))],
            ..SessionPlan::done("hello, world")
        });
    }
    harness.plan(SessionPlan::done("merged, but wrong"));
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Cant { why }) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("still needs fixing after 3 rounds"), "{why}");
    assert_eq!(unit(&harness, id).state, State::Stuck);
    let sessions: Vec<String> = starts_of(&harness, "claude")[1..]
        .iter()
        .map(prompt_of)
        .collect();
    assert_eq!(sessions.len(), 3 * 2 + 1);
    let merges = sessions
        .iter()
        .filter(|prompt| prompt.contains(lane::CONFLICT_FINDINGS))
        .count();
    let fixes = sessions
        .iter()
        .filter(|prompt| prompt.contains("The fix fails the check greeting"))
        .count();
    assert_eq!((merges, fixes), (CONFLICT_ROUNDS as usize, 3));
}

#[test]
fn a_conflict_the_branch_merges_cleanly_is_gated_on_the_head_the_harness_pushed() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-gated");
    no_breaks_check(&harness, &gh);
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, "other.txt", "from main");
    says_conflicting(&gh, 1);
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let head = gh.head_of(1);
    assert_ne!(head, opened);
    assert_eq!(
        support::git(&harness.origin, &["show", &format!("{head}:other.txt")]),
        "from main"
    );
    assert_eq!(gated(&harness, NO_BREAKS), vec![head.clone()]);
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, PR_PROBE, 1, &head)
    );
}

#[test]
fn github_reporting_the_head_before_the_lanes_sync_push_once_is_asked_again_and_the_unit_lands_without_another_round()
 {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, "other.txt", "from main");
    says_conflicting(&gh, 1);
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let pushed = gh.head_of(1);
    assert_ne!(pushed, opened);
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, PR_PROBE, 1, &pushed)
    );
    std::fs::remove_file(gh.pr(1).join("mergeable")).unwrap();
    std::fs::write(gh.pr(1).join("stale_head"), &opened).unwrap();
    harness.clock.advance(EVERY);
    let clock = harness.clock.clone();
    let ran = Probes::new(&mut harness.store())
        .run_due(&lane.probes, &|| clock.now())
        .unwrap();
    assert_eq!(
        ran.iter()
            .map(|ran| (ran.arg.clone(), ran.probed.clone()))
            .collect::<Vec<_>>(),
        vec![(
            lane::pr_arg(1, &pushed, id, 1),
            tracker::Probed::NotYet {
                checked_at: harness.clock.now(),
                why: lane::still_reports_earlier_head(1, &opened, &pushed),
            }
        )]
    );
    gh.checks_on_head(1, PASSED_TEST);
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Landed(_)) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert_eq!(unit(&harness, id).state, State::Done);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(
        gh.called(&format!("pr merge 1 --squash --match-head-commit {pushed}")),
        1,
        "{:?}",
        gh.calls()
    );
}

fn origin_file(harness: &Harness, commit: &str, file: &str) -> String {
    support::git(&harness.origin, &["show", &format!("{commit}:{file}")])
}

#[test]
fn a_conflict_in_a_file_a_resolver_settles_is_pushed_gated_and_merged_with_no_session() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    no_breaks_check(&harness, &gh);
    let id = add(&harness, "factory-resolves");
    harness.plan(writes_the_list());
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, "other.txt", "from main");
    support::push_elsewhere(&harness.origin, LIST, "theirs");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(resolver_runs(), vec![vec![String::from(LIST)]]);
    let head = gh.head_of(1);
    assert_eq!(gated(&harness, NO_BREAKS), vec![head.clone()]);
    assert_eq!(
        support::git(&harness.origin, &["rev-parse", &format!("{head}^1")]),
        opened
    );
    assert_eq!(origin_file(&harness, &head, LIST), "settled");
    assert_eq!(origin_file(&harness, &head, GREETING), "hello, world");
    assert_eq!(origin_file(&harness, &head, "other.txt"), "from main");
    let listed = support::git(&harness.origin, &["ls-tree", "--name-only", &head]);
    assert!(
        !listed.contains("stray.txt"),
        "a resolver changes only the files it was handed: {listed}"
    );
}

fn factory_resolves_nothing(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    lands_with_resolvers(cx, unit, Vec::new())
}

fn lands_a_session_offered(cx: &mut Cx<'_>, unit: &Unit, command: &str) -> Result<Outcome, Stop> {
    let asked = lane::Ask {
        may_prove: vec![lane::Run::from(&support::run_check("prove", command))],
        ..support::ask(&unit.body)
    };
    match support::asked_and_gate_with(cx, &asked, &support::greeting_checks())? {
        Ok((workspace, checked)) => {
            cx.land_by_pull_request(&workspace, checked, &pull_request(Merges::Factory))
        }
        Err(outcome) => Ok(outcome),
    }
}

fn factory_offers_one_command(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    lands_a_session_offered(cx, unit, "cargo test --no-fail-fast")
}

fn factory_offers_another_command(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    lands_a_session_offered(cx, unit, "cargo test")
}

#[test]
fn a_unit_that_waits_to_land_lands_on_a_build_that_offers_its_finished_session_another_command() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let begins = Lane {
        owner_program: factory_offers_one_command,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    begins.work(Mode::Once);
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.clock.advance(EVERY);
    let goes_on = Lane {
        owner_program: factory_offers_another_command,
        build: support::next_build(),
        ..Lane::new(&harness, &gh)
    };
    let settled = goes_on.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
}

#[test]
fn a_conflict_a_session_settled_keeps_its_place_on_a_build_whose_resolver_would_have_settled_it() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let begins = Lane {
        owner_program: factory_resolves_nothing,
        ..Lane::new(&harness, &gh)
    };
    no_breaks_check(&harness, &gh);
    let id = add(&harness, "owner");
    harness.plan(writes_the_list());
    begins.work(Mode::Once);
    support::push_elsewhere(&harness.origin, LIST, "theirs");
    harness.plan(SessionPlan::writes(LIST, "both"));
    harness.clock.advance(EVERY);
    let settled = begins.work(Mode::Once);
    assert!(
        matches!(settled.last().unwrap().ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.clock.advance(EVERY);
    let goes_on = Lane {
        owner_program: factory_resolves,
        build: support::next_build(),
        ..Lane::new(&harness, &gh)
    };
    let settled = goes_on.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(starts_of(&harness, "claude").len(), 2);
    assert_eq!(resolver_runs(), Vec::<Vec<String>>::new());
    assert_eq!(origin_file(&harness, &gh.head_of(1), LIST), "both");
}

#[test]
fn a_change_to_a_file_the_branch_deleted_merges_with_no_session_when_a_resolver_deletes_it() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    no_breaks_check(&harness, &gh);
    support::push_elsewhere(&harness.origin, LIST, "first\n");
    let id = add(&harness, "keeps-deleted");
    harness.plan(SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes(LIST, "first\nours\n")
    });
    lane.work(Mode::Once);
    assert_eq!(origin_file(&harness, &gh.head_of(1), LIST), "first\nours");
    support::push_deletion_elsewhere(&harness.origin, LIST);
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    let head = gh.head_of(1);
    let files = support::git(&harness.origin, &["ls-tree", "--name-only", &head]);
    assert!(!files.lines().any(|file| file == LIST), "{files}");
    assert_eq!(origin_file(&harness, &head, GREETING), "hello, world");
}

#[test]
fn a_base_that_keeps_moving_into_a_conflict_a_resolver_settles_still_uses_up_the_conflict_rounds() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    no_breaks_check(&harness, &gh);
    let id = add(&harness, "factory-resolves");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    base_moves_into_a_conflict_in(&harness, &gh, LIST, u32::MAX);
    harness.plan(writes_the_list());
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Cant { why }) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert!(
        why.contains(&format!(
            "still conflicts with main after merging it in {CONFLICT_ROUNDS} times"
        )),
        "{why}"
    );
    assert_eq!(unit(&harness, id).state, State::Stuck);
    assert_eq!(resolver_runs().len(), CONFLICT_ROUNDS as usize);
    assert_eq!(gated(&harness, NO_BREAKS).len(), CONFLICT_ROUNDS as usize);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
}

#[test]
fn of_two_conflicted_files_the_session_is_told_only_the_one_no_resolver_settled() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    no_breaks_check(&harness, &gh);
    add(&harness, "factory-resolves");
    harness.plan(writes_the_list());
    lane.work(Mode::Once);
    support::push_elsewhere(&harness.origin, LIST, "theirs");
    support::push_elsewhere(&harness.origin, GREETING, "hi");
    harness.plan(SessionPlan::done("hello, world"));
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let sessions = starts_of(&harness, "claude");
    assert_eq!(sessions.len(), 2);
    let prompt = prompt_of(&sessions[1]);
    assert!(prompt.contains(lane::CONFLICT_FINDINGS), "{prompt}");
    assert!(prompt.contains(&format!("- {GREETING}")), "{prompt}");
    assert!(
        prompt.contains(&format!("elsewhere: {GREETING}")),
        "{prompt}"
    );
    assert!(!prompt.contains(LIST), "{prompt}");
    let head = gh.head_of(1);
    assert_eq!(origin_file(&harness, &head, LIST), "settled");
    assert_eq!(origin_file(&harness, &head, GREETING), "hello, world");
    support::git(
        &harness.origin,
        &["merge-base", "--is-ancestor", "main", &head],
    );
}

#[test]
fn a_file_no_resolver_truly_settled_goes_to_the_session_as_the_merge_left_it() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    no_breaks_check(&harness, &gh);
    add(&harness, "falls-short");
    harness.plan(writes_the_list());
    lane.work(Mode::Once);
    support::push_elsewhere(&harness.origin, LIST, "theirs");
    harness.plan(SessionPlan {
        copies: vec![(String::from(LIST), String::from("seen.txt"))],
        ..SessionPlan::writes("notes.txt", "looked")
    });
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let sessions = starts_of(&harness, "claude");
    assert_eq!(sessions.len(), 2, "no resolver settled the file");
    let prompt = prompt_of(&sessions[1]);
    assert!(prompt.contains(&format!("- {LIST}")), "{prompt}");
    let seen = origin_file(&harness, &gh.head_of(1), "seen.txt");
    for part in ["<<<<<<< ", "ours", "theirs", ">>>>>>> "] {
        assert!(seen.contains(part), "{seen}");
    }
}

const LISTS_THE_PARTS: &str =
    "if grep -q broken part-*.txt; then echo unreadable >&2; exit 3; fi; cat part-*.txt > list.txt";

fn factory_writes_the_list_again(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                gate: vec![support::check(NO_BREAKS, NO_BREAKS)],
                base_moved: lane::BaseMoved::Rechecks { times: 2 },
                resolvers: vec![Resolver::writes_again(
                    "list",
                    LIST,
                    "sh",
                    ["-c", LISTS_THE_PARTS],
                )],
                ..pull_request(Merges::Factory)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

fn lands_a_part_beside_a_moved_list(ours: &str, writes_the_list: bool) -> String {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: factory_writes_the_list_again,
        ..Lane::new(&harness, &gh)
    };
    let listed = Arc::new(Mutex::new(String::new()));
    let last_checked = listed.clone();
    harness.check_does(NO_BREAKS, move |spec| {
        *last_checked.lock().unwrap() =
            std::fs::read_to_string(spec.dir.join(LIST)).unwrap_or_default();
        std::fs::write(&spec.output, "ok\n").unwrap();
        vec![support::exited(0)]
    });
    let id = add(&harness, "owner");
    let mut plan = SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes("part-ours.txt", ours)
    };
    if writes_the_list {
        plan.writes.push((LIST.to_owned(), ours.to_owned()));
    }
    harness.plan(plan);
    lane.work(Mode::Once);
    support::push_elsewhere(&harness.origin, "part-main.txt", "main\n");
    support::push_elsewhere(&harness.origin, LIST, "main\n");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    let landed = support::remote_file(&harness, LIST);
    assert_eq!(listed.lock().unwrap().trim_end(), landed.trim_end());
    landed
}

#[test]
fn a_lane_writes_a_file_a_merge_left_stale_again_before_its_check_and_starts_no_session() {
    for conflicts in [true, false] {
        assert_eq!(
            lands_a_part_beside_a_moved_list("ours\n", conflicts),
            "main\nours",
            "conflicts: {conflicts}"
        );
    }
}

#[test]
fn a_merge_without_a_conflict_goes_to_the_check_as_it_is_when_its_file_cannot_be_written() {
    assert_eq!(lands_a_part_beside_a_moved_list("broken\n", false), "main");
}

fn tests_run() -> lane::Run {
    lane::Run {
        name: String::from("tests"),
        command: vec![String::from("tests")],
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    }
}

fn offers_new_tests(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => {
            let asked = pull_request(Merges::Factory);
            let fix = lane::Ask {
                may_prove: vec![tests_run()],
                ..asked.fix.clone()
            };
            cx.land_by_pull_request(&workspace, checked, &PullRequest { fix, ..asked })
        }
        Err(outcome) => Ok(outcome),
    }
}

#[test]
fn a_session_that_merges_a_conflict_is_not_offered_new_tests_and_the_fix_after_it_is() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: offers_new_tests,
        ..Lane::new(&harness, &gh)
    };
    add(&harness, "owner");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    base_moves_into_a_conflict_at_each_merge(&harness, &gh, 1);
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan::done("merged, but wrong"));
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    let store = harness.store();
    let sql = store.sql().unwrap();
    let asked: Vec<(bool, bool)> = sql
        .prepare("SELECT input FROM effect WHERE kind = 'session' ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|input| {
            let ask: lane::Ask = serde_json::from_str(&input.unwrap()).unwrap();
            (
                ask.prompt.contains(lane::CONFLICT_FINDINGS),
                !ask.may_prove.is_empty(),
            )
        })
        .collect();
    assert_eq!(asked, [(false, false), (true, false), (false, true)]);
}

const NOTES: &str = "notes";
const OUR_NOTE: &str = "notes/0002-ours.txt";
const OUR_NOTE_AFTER_THEIRS: &str = "notes/0003-ours.txt";

fn factory_numbers_the_notes(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                gate: vec![support::check(NO_BREAKS, NO_BREAKS)],
                base_moved: lane::BaseMoved::Rechecks { times: 2 },
                resolvers: vec![Resolver::numbers("notes", NOTES)],
                ..pull_request(Merges::Factory)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

fn lane_that_numbers<'h>(harness: &'h Harness, gh: &'h FakeGh) -> Lane<'h> {
    Lane {
        owner_program: factory_numbers_the_notes,
        resolvers: vec![Resolver::numbers("notes", NOTES)],
        ..Lane::new(harness, gh)
    }
}

fn starts_the_notes(harness: &Harness) {
    support::push_elsewhere(&harness.origin, "other.txt", "other");
    let elsewhere = harness.origin.with_file_name("elsewhere");
    std::fs::create_dir(elsewhere.join(NOTES)).unwrap();
    support::push_elsewhere(&harness.origin, "notes/0001-first.txt", "first");
}

fn writes_our_note() -> SessionPlan {
    SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes(OUR_NOTE, "ours")
    }
}

fn notes_at(harness: &Harness, commit: &str) -> Vec<String> {
    let listed = ["ls-tree", "--name-only", commit, "notes/"];
    support::git(&harness.origin, &listed)
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_lane_that_merges_the_base_branch_numbers_its_own_file_after_the_one_there_with_no_session() {
    for theirs in ["notes/0002-theirs.txt", OUR_NOTE] {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = lane_that_numbers(&harness, &gh);
        no_breaks_check(&harness, &gh);
        starts_the_notes(&harness);
        let id = add(&harness, "owner");
        harness.plan(writes_our_note());
        lane.work(Mode::Once);
        support::push_elsewhere(&harness.origin, theirs, "theirs");
        std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
        harness.clock.advance(EVERY);
        let settled = lane.work(Mode::UntilEmpty);
        landed_alone(&harness, &gh, id, &settled);
        assert_eq!(starts_of(&harness, "claude").len(), 1);
        let head = gh.head_of(1);
        assert_eq!(gated(&harness, NO_BREAKS), vec![head.clone()]);
        assert_eq!(
            notes_at(&harness, &head),
            ["notes/0001-first.txt", theirs, OUR_NOTE_AFTER_THEIRS]
        );
        assert_eq!(origin_file(&harness, &head, theirs), "theirs");
        assert_eq!(origin_file(&harness, &head, OUR_NOTE_AFTER_THEIRS), "ours");
    }
}

#[test]
fn a_session_handed_a_conflict_finds_the_file_numbered_already() {
    for theirs in ["notes/0002-theirs.txt", OUR_NOTE] {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = lane_that_numbers(&harness, &gh);
        no_breaks_check(&harness, &gh);
        starts_the_notes(&harness);
        add(&harness, "owner");
        harness.plan(writes_our_note());
        lane.work(Mode::Once);
        support::push_elsewhere(&harness.origin, theirs, "theirs");
        support::push_elsewhere(&harness.origin, GREETING, "hi");
        harness.plan(SessionPlan {
            greeting: Some(String::from("hello, world")),
            copies: vec![(OUR_NOTE_AFTER_THEIRS.to_owned(), String::from("seen.txt"))],
            ..SessionPlan::done("hello, world")
        });
        harness.clock.advance(EVERY);
        lane.work(Mode::Once);
        let sessions = starts_of(&harness, "claude");
        assert_eq!(sessions.len(), 2);
        let prompt = prompt_of(&sessions[1]);
        assert!(prompt.contains(&format!("- {GREETING}")), "{prompt}");
        assert!(!prompt.contains(&format!("- {OUR_NOTE}")), "{prompt}");
        let head = gh.head_of(1);
        assert_eq!(origin_file(&harness, &head, "seen.txt"), "ours");
        assert_eq!(
            notes_at(&harness, &head),
            ["notes/0001-first.txt", theirs, OUR_NOTE_AFTER_THEIRS]
        );
    }
}

#[test]
fn a_session_that_merges_the_base_branch_itself_has_its_file_numbered_before_the_check() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = lane_that_numbers(&harness, &gh);
    starts_the_notes(&harness);
    add(&harness, "owner");
    let origin = harness.origin.clone();
    harness.sessions_know_their_unit(move |_, spec| {
        std::fs::create_dir_all(spec.dir.join(NOTES)).unwrap();
        std::fs::write(spec.dir.join(OUR_NOTE), "ours").unwrap();
        support::git(&spec.dir, &["add", "-A"]);
        support::git(&spec.dir, &["commit", "-q", "-m", "ours"]);
        support::push_elsewhere(&origin, "notes/0002-theirs.txt", "theirs");
        support::git(&spec.dir, &["fetch", "-q", "origin"]);
        support::git(&spec.dir, &["merge", "-q", "--no-edit", "origin/main"]);
        SessionPlan::done("hello, world")
    });
    lane.work(Mode::Once);
    let head = gh.head_of(1);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(
        notes_at(&harness, &head),
        [
            "notes/0001-first.txt",
            "notes/0002-theirs.txt",
            OUR_NOTE_AFTER_THEIRS
        ]
    );
    assert_eq!(origin_file(&harness, &head, OUR_NOTE_AFTER_THEIRS), "ours");
}

fn base_gains_their_note_and_the_owner_updates_the_branch(origin: &std::path::Path, branch: &str) {
    support::push_elsewhere(origin, "notes/0002-theirs.txt", "theirs");
    let dir = origin.parent().unwrap();
    let from = origin.to_str().unwrap();
    support::git(dir, &["clone", "-q", "-b", branch, from, "owners"]);
    let owners = dir.join("owners");
    support::git(&owners, &["merge", "-q", "--no-edit", "origin/main"]);
    support::git(&owners, &["push", "-q", "origin", branch]);
}

#[test]
fn a_newer_base_that_came_in_with_the_pull_requests_branch_during_a_fix_keeps_its_file_numbers() {
    for the_session_merges_the_branch in [false, true] {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = lane_that_numbers(&harness, &gh);
        no_breaks_check(&harness, &gh);
        starts_the_notes(&harness);
        add(&harness, "owner");
        harness.plan(writes_our_note());
        lane.work(Mode::Once);
        let branch = gh.branch_of(1);
        gh.checks_on_head(1, FAILED_TEST);
        let origin = harness.origin.clone();
        harness.sessions_know_their_unit(move |_, spec| {
            base_gains_their_note_and_the_owner_updates_the_branch(&origin, &branch);
            if the_session_merges_the_branch {
                support::git(&spec.dir, &["fetch", "-q", "origin", &branch]);
                support::git(&spec.dir, &["merge", "-q", "--no-edit", "FETCH_HEAD"]);
            }
            SessionPlan::writes("fix.txt", "fixed")
        });
        harness.clock.advance(EVERY);
        lane.work(Mode::Once);
        assert_eq!(starts_of(&harness, "claude").len(), 2);
        let head = gh.head_of(1);
        assert_eq!(origin_file(&harness, &head, "fix.txt"), "fixed");
        assert_eq!(
            notes_at(&harness, &head),
            [
                "notes/0001-first.txt",
                "notes/0002-theirs.txt",
                OUR_NOTE_AFTER_THEIRS
            ],
            "the session merged the branch: {the_session_merges_the_branch}"
        );
        assert_eq!(
            origin_file(&harness, &head, "notes/0002-theirs.txt"),
            "theirs"
        );
        assert_eq!(origin_file(&harness, &head, OUR_NOTE_AFTER_THEIRS), "ours");
    }
}
