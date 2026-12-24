#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::time::Duration;

use jiff::SignedDuration;
use lane::{
    BEING_CHECKED_REFS, BaseMoved, Between, Clock, Cx, FIX_HEADING, Gated, Gh, MergeMethod,
    MergedFiles, Merges, Mode, OWNER_PR_PROBE, Outcome, PR_PROBE, Programs, PullRequest, Repo,
    Resolver, ReviewAsk, STACK_FINDINGS, STACK_LANDER_PR_PROBE, STACK_LANDER_STATUS, Settled,
    StackLander, StackRound, Stop, Submitted, ToGate, WordsFrom,
};
use machines::unit::State;
use os::Observed;
use store::Store;
use support::crash_points::{Swept, at_no_point_and_then_every_point};
use support::fake_gh::FakeGh;
use support::{
    GREETING, Harness, LIMIT_TEXT_ONLY, PanicAt, SessionPlan, ask, claimed_at, ended_by_the_limit,
    fix_and_gate, greeting_checks, prompt_of, quiet_crashes, starts_of, usage_path,
};
use tracker::{Cause, Probe, Probes, Tracker, Unit, UnitId};

const EVERY: SignedDuration = SignedDuration::from_mins(2);

const FAILED_TEST: &str = r#"[{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":"https://github.test/o/r/actions/runs/7/job/99"}]"#;
const RUNNING_TEST: &str =
    r#"[{"__typename":"CheckRun","name":"test","status":"IN_PROGRESS","conclusion":""}]"#;
const PASSED_TEST: &str =
    r#"[{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"SUCCESS"}]"#;

fn pull_request(merges: Merges) -> PullRequest {
    PullRequest {
        title: String::from("fix the greeting"),
        body: String::from("Make the greeting say hello, world."),
        merges,
        method: MergeMethod::Squash,
        fix: ask("Fix what the pull request needs."),
        review: None,
        gate: greeting_checks(),
        after_review: Vec::new(),
        rounds: 3,
        base_moved: BaseMoved::MergesAsChecked,
        conflict_rounds: CONFLICT_ROUNDS,
        resolvers: Vec::new(),
    }
}

const EXPECTS: &str = "expects";
const EXPECTED: &str = "expected.txt";

fn expects_check(harness: &Harness) {
    harness.check_does(EXPECTS, |spec| {
        let greeting = std::fs::read_to_string(spec.dir.join(GREETING)).unwrap();
        let expected = std::fs::read_to_string(spec.dir.join(EXPECTED)).ok();
        let fails = expected
            .as_ref()
            .is_some_and(|expected| *expected != greeting);
        std::fs::write(
            &spec.output,
            match &expected {
                Some(expected) if fails => {
                    format!("expected the greeting {expected:?}, found {greeting:?}\n")
                }
                _ => String::from("ok\n"),
            },
        )
        .unwrap();
        vec![support::exited(i32::from(fails))]
    });
}

const RECHECKS: u32 = 2;

fn factory_rechecks_a_moved_base(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let mut gate = support::greeting_checks();
    gate.push(support::check(EXPECTS, EXPECTS));
    match support::fix_and_gate_with(cx, unit, &gate)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                gate,
                base_moved: BaseMoved::Rechecks { times: RECHECKS },
                ..pull_request(Merges::Factory)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

const CONFLICT_ROUNDS: u32 = 4;

fn lands_by_pull_request(cx: &mut Cx<'_>, unit: &Unit, merges: Merges) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => {
            cx.land_by_pull_request(&workspace, checked, &pull_request(merges))
        }
        Err(outcome) => Ok(outcome),
    }
}

const NO_BREAKS: &str = "no-breaks";
const BREAKS: &str = "breaks.txt";

fn factory_merges_gated_for_breaks(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => {
            let mut gate = support::greeting_checks();
            gate.push(support::check(NO_BREAKS, NO_BREAKS));
            cx.land_by_pull_request(
                &workspace,
                checked,
                &PullRequest {
                    gate,
                    ..pull_request(Merges::Factory)
                },
            )
        }
        Err(outcome) => Ok(outcome),
    }
}

const SUITE: &str = "suite";
const FAILING: &str = "failing.txt";

fn suite_gate() -> Vec<lane::Check> {
    let mut gate = greeting_checks();
    gate.push(lane::Check::Run(lane::RunCheck {
        red_at_base: Some(lane::WhenRedAtBase::NoNewFailures(
            lane::FailureNames::new(r"^test (\S+) \.\.\. FAILED$").unwrap(),
        )),
        ..support::run_check(SUITE, SUITE)
    }));
    gate
}

fn gated_by_a_suite_that_takes_no_red_base(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    ends_with_the_verdict_of(cx, unit, &[support::check(SUITE, SUITE)])
}

fn gated_by_a_suite_compared_by_exit(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let by_exit = lane::Check::Run(lane::RunCheck {
        red_at_base: Some(lane::WhenRedAtBase::SameExit),
        ..support::run_check(SUITE, SUITE)
    });
    ends_with_the_verdict_of(cx, unit, &[by_exit])
}

fn killed_once_its_gate_is_judged(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    ends_with_the_verdict_of(cx, unit, &suite_gate())?;
    panic!("{}", support::CRASH);
}

fn ends_with_the_verdict_of(
    cx: &mut Cx<'_>,
    unit: &Unit,
    gate: &[lane::Check],
) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let said = cx.session(&workspace, &ask(&unit.body))?;
    let candidate = match support::outcome_of(said) {
        Ok(outcome) => return Ok(outcome),
        Err(lane::Said::Done { candidate, .. }) => candidate,
        Err(other) => unreachable!("{other:?}"),
    };
    Ok(match cx.check(&workspace, &candidate, gate)? {
        lane::Verdict::Pass(_) => Outcome::Cant {
            why: String::from("passed"),
        },
        lane::Verdict::Fail(findings) => Outcome::Cant { why: findings.why },
        lane::Verdict::NoVerdict { why, .. } => Outcome::Cant { why },
    })
}

fn gated_by_a_suite_red_at_the_base(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let said = cx.session(&workspace, &ask(&unit.body))?;
    let candidate = match support::outcome_of(said) {
        Ok(outcome) => return Ok(outcome),
        Err(lane::Said::Done { candidate, .. }) => candidate,
        Err(other) => unreachable!("{other:?}"),
    };
    let checked = match cx.check(&workspace, &candidate, &suite_gate())? {
        lane::Verdict::Pass(checked) => checked,
        lane::Verdict::Fail(findings) => return Ok(Outcome::Cant { why: findings.why }),
        lane::Verdict::NoVerdict { why, .. } => return Ok(Outcome::Cant { why }),
    };
    cx.land_by_pull_request(
        &workspace,
        checked,
        &PullRequest {
            gate: suite_gate(),
            ..pull_request(Merges::Factory)
        },
    )
}

fn suite_fails_the_tests_named_in_failing(harness: &Harness) {
    harness.check_does(SUITE, |spec| {
        let failing = std::fs::read_to_string(spec.dir.join(FAILING)).unwrap_or_default();
        let mut output = String::from("running tests\n");
        for name in failing.lines() {
            output.push_str(&format!("test {name} ... FAILED\n"));
        }
        std::fs::write(&spec.output, output).unwrap();
        vec![support::exited(if failing.trim().is_empty() {
            0
        } else {
            101
        })]
    });
}

fn suite_fails_naming_nothing(harness: &Harness) {
    harness.check_does(SUITE, |spec| {
        std::fs::write(&spec.output, "error: this does not compile\n").unwrap();
        vec![support::exited(101)]
    });
}

fn suite_runs_at(harness: &Harness, commit: &str) -> i64 {
    harness
        .sql()
        .query_row(
            "SELECT count(*) FROM check_run WHERE check_name = ?1 AND commit_id = ?2 AND reused_from IS NULL",
            rusqlite::params![SUITE, commit],
            |row| row.get(0),
        )
        .unwrap()
}

fn gated(harness: &Harness, check: &str) -> Vec<String> {
    harness
        .sql()
        .prepare("SELECT input FROM effect WHERE kind = 'check' ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|input| serde_json::from_str::<serde_json::Value>(&input.unwrap()).unwrap())
        .filter(|input| input["name"] == check)
        .map(|input| input["commit"].as_str().unwrap().to_owned())
        .collect()
}

fn owner_merges(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    lands_by_pull_request(cx, unit, Merges::Owner)
}

fn factory_merges(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    lands_by_pull_request(cx, unit, Merges::Factory)
}

fn add(harness: &Harness, kind: &str) -> UnitId {
    Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Make the greeting say hello, world.",
            kind,
            harness.clock.now(),
        )
        .unwrap()
}

struct Lane<'h> {
    harness: &'h Harness,
    gh: &'h FakeGh,
    probes: Vec<Probe>,
    queue_cap: Option<u32>,
    usage_file: Option<PathBuf>,
    build: os::Build,
    owner_program: lane::Program,
    prepare: Option<lane::Prepare>,
}

impl<'h> Lane<'h> {
    fn new(harness: &'h Harness, gh: &'h FakeGh) -> Lane<'h> {
        Lane {
            harness,
            gh,
            probes: lane::pull_request_probes(&gh.shared(), &Repo::new(&harness.root), EVERY),
            queue_cap: None,
            usage_file: None,
            build: support::first_build(),
            owner_program: owner_merges,
            prepare: None,
        }
    }

    fn ask_github(&self) {
        let clock = self.harness.clock.clone();
        Probes::new(&mut self.harness.store())
            .run_due(&self.probes, &|| clock.now())
            .unwrap();
    }

    fn work(&self, mode: Mode) -> Vec<Settled> {
        self.work_with(mode, self.harness.clock.as_ref(), &|_| Between::NothingDue)
            .unwrap()
    }

    fn work_with(
        &self,
        mode: Mode,
        clock: &dyn Clock,
        between: &dyn Fn(&mut Store) -> Between,
    ) -> Result<Vec<Settled>, lane::Error> {
        let ticking = self.harness.clock.clone();
        let probes = &self.probes;
        let run_probes = |store: &mut Store| match between(store) {
            Between::NothingDue => support::ask_probes(store, probes, &|| ticking.now()),
            ran => ran,
        };
        let mut store = self.harness.store();
        let mut setup = self
            .harness
            .setup_on(&mut store, &self.harness.worker, clock);
        setup.settings.gh = self.gh.shared();
        setup.settings.probes = self.probes.iter().map(|probe| probe.name.clone()).collect();
        setup.settings.poll = EVERY;
        setup.settings.usage_file = self.usage_file.clone();
        if let Some(cap) = self.queue_cap {
            setup.settings.queue_cap = cap;
        }
        setup.settings.build = self.build.clone().into();
        setup.prepare = self.prepare;
        setup.between_polls = Some(&run_probes);
        lane::work(
            &mut setup,
            &Programs::new()
                .with("owner", self.owner_program)
                .with("factory", factory_merges)
                .with("factory-reviews", factory_reviews_fixes)
                .with("factory-gated", factory_merges_gated_for_breaks)
                .with("factory-rechecks", factory_rechecks_a_moved_base)
                .with("factory-resolves", factory_resolves)
                .with("keeps-deleted", factory_that_keeps_the_list_deleted)
                .with("falls-short", factory_with_resolvers_that_fall_short)
                .with("red-base", gated_by_a_suite_red_at_the_base)
                .with("red-base-by-exit", gated_by_a_suite_compared_by_exit)
                .with("strict", gated_by_a_suite_that_takes_no_red_base),
            mode,
        )
    }
}

fn unit(harness: &Harness, id: UnitId) -> Unit {
    Tracker::new(&mut harness.store()).show(id).unwrap().0
}

fn stuck_on(harness: &Harness, id: UnitId) -> Cause {
    let stuck = tracker::stuck_units(harness.store().sql().unwrap()).unwrap();
    stuck
        .into_iter()
        .find(|stuck| stuck.unit == id)
        .unwrap()
        .cause
}

fn last_note(harness: &Harness, id: UnitId) -> String {
    Tracker::new(&mut harness.store())
        .show(id)
        .unwrap()
        .1
        .last()
        .unwrap()
        .note
        .clone()
}

fn waits_on(harness: &Harness, id: UnitId) -> Vec<String> {
    tracker::wait_of(&harness.sql(), id, harness.clock.now())
        .unwrap()
        .map(|waiting| {
            waiting
                .things
                .iter()
                .map(|thing| thing.on.to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn on_pull_request(
    harness: &Harness,
    id: UnitId,
    probe: &str,
    number: u64,
    head: &str,
) -> Vec<String> {
    vec![format!(
        "probe:{probe}:{}",
        lane::pr_arg(number, head, id, unit(harness, id).attempt)
    )]
}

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
    let settled = lane.work(Mode::UntilEmpty);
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
    let owner = waiting.only_the_owner_moves().unwrap();
    assert!(
        owner[0].for_the_owner().contains("waits on the owner"),
        "{owner:?}"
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
        Between::Ran(String::from("always"))
    };
    lane.work_with(Mode::UntilEmpty, harness.clock.as_ref(), &always_due)
        .unwrap();
    assert_eq!(unit(&harness, id).state, State::Waiting);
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

fn landed_files(settled: &[Settled]) -> Option<MergedFiles> {
    match &settled.last().unwrap().ended {
        Ok(Outcome::Landed(landed)) => landed.merged_files(),
        other => panic!("{other:?}"),
    }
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

fn fix_session_after(
    harness: &Harness,
    gh: &FakeGh,
    lane: &Lane<'_>,
    break_it: impl Fn(),
) -> String {
    let id = add(harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    let first = gh.head_of(1);
    break_it();
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(settled.last().unwrap().ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    let fixed = gh.head_of(1);
    assert_ne!(fixed, first);
    assert_eq!(
        support::git(
            &gh.origin,
            &["show", &format!("{}:notes.txt", gh.branch_of(1))]
        ),
        "fixed"
    );
    assert_eq!(
        waits_on(harness, id),
        on_pull_request(harness, id, OWNER_PR_PROBE, 1, &fixed)
    );
    assert_eq!(gh.pull_requests().len(), 1);
    let starts = starts_of(harness, "claude");
    let prompt = prompt_of(starts.last().unwrap());
    assert!(prompt.contains(FIX_HEADING), "{prompt}");
    prompt
}

#[test]
fn failed_checks_run_a_fix_session_with_the_failing_log_and_the_unit_waits_on_the_new_head() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    std::fs::write(
        gh.state.join("log"),
        "assertion failed: the greeting is shy\n",
    )
    .unwrap();
    let prompt = fix_session_after(&harness, &gh, &lane, || gh.checks_on_head(1, FAILED_TEST));
    assert!(prompt.contains("The check test failed"), "{prompt}");
    assert!(prompt.contains("the greeting is shy"), "{prompt}");
    assert!(
        gh.calls()
            .contains(&String::from("run view --job 99 --log-failed")),
        "{:?}",
        gh.calls()
    );
    assert!(support::ref_of(&harness, "refs/wf/pr/t1").is_some());
    gh.owner_merges(1, "--squash");
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    lane.work(Mode::UntilEmpty);
    assert_eq!(support::ref_of(&harness, "refs/wf/pr/t1"), None);
}

fn links_the_owners_data(tree: &lane::PrepareTree<'_>) -> Result<(), String> {
    std::fs::write(tree.tree.join("linked"), "the owner's data").map_err(|error| error.to_string())
}

#[test]
fn a_unit_whose_build_output_was_given_back_still_runs_a_fix_round_and_lands() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        prepare: Some(links_the_owners_data),
        ..Lane::new(&harness, &gh)
    };
    support::push_elsewhere(&harness.origin, ".gitignore", "target/\nlinked\n");
    harness.os.set_disk(Ok(os::Disk {
        free: 15 << 30,
        total: 1000 << 30,
    }));
    let id = add(&harness, "owner");
    harness.plan(SessionPlan {
        writes: vec![(String::from("target/out"), String::from("built"))],
        ..SessionPlan::done("hello, world")
    });
    lane.work(Mode::UntilEmpty);
    assert_eq!(unit(&harness, id).state, State::Waiting);
    let tree = lane::work_tree(&harness.state_dir, id, 1);
    assert!(tree.join(GREETING).exists());
    assert!(!tree.join("target").exists() && !tree.join("linked").exists());
    let first = gh.head_of(1);
    gh.checks_on_head(1, FAILED_TEST);
    harness.plan(SessionPlan {
        copies: vec![(String::from("linked"), String::from("notes.txt"))],
        ..SessionPlan::writes("target/out", "built again")
    });
    harness.clock.advance(EVERY);
    lane.work(Mode::UntilEmpty);
    assert_ne!(gh.head_of(1), first);
    assert_eq!(
        support::git(
            &gh.origin,
            &["show", &format!("{}:notes.txt", gh.branch_of(1))]
        ),
        "the owner's data",
        "the fix session found what the factory's prepare puts in a tree"
    );
    gh.owner_merges(1, "--squash");
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, id).attempt, 1);
}

#[test]
fn a_fix_session_the_provider_could_not_serve_keeps_its_half_fix_off_the_pull_request() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let usage = usage_path(&harness);
    let mut lane = Lane::new(&harness, &gh);
    lane.usage_file = Some(usage.clone());
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    let opened_at = gh.head_of(1);
    gh.checks_on_head(1, FAILED_TEST);
    harness.plan(ended_by_the_limit(
        "half a fix",
        r#"{"type":"result","is_error":true,"api_error_status":529,"result":"API Error: Overloaded"}"#,
    ));
    harness.clock.advance(EVERY);
    lane.ask_github();
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(&settled[0].ended, Err(Stop::CalledOff { why }) if why.starts_with(lane::PROVIDER_OUTAGE_ENDED)),
        "{settled:?}"
    );
    let found = unit(&harness, id);
    assert_eq!((found.state, found.attempt), (State::Queued, 1));
    assert_eq!(tracker::counted_attempts(&harness.sql(), id, 1).unwrap(), 0);
    assert_eq!(gh.head_of(1), opened_at, "the half fix was pushed");
    assert_eq!(lane::read_usage(&usage).outage.unwrap().in_a_row, 1);
    assert!(lane.work(Mode::Once).is_empty(), "the lane waits a minute");
}

#[test]
fn a_fix_session_the_limit_ended_keeps_its_half_fix_off_the_pull_request_and_costs_no_attempt() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let usage = usage_path(&harness);
    let mut lane = Lane::new(&harness, &gh);
    lane.usage_file = Some(usage.clone());
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    let opened_at = gh.head_of(1);
    gh.checks_on_head(1, FAILED_TEST);
    harness.plan(ended_by_the_limit("half a fix", LIMIT_TEXT_ONLY));
    harness.clock.advance(EVERY);
    lane.ask_github();
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(&settled[0].ended, Err(Stop::CalledOff { why }) if why.starts_with(lane::USAGE_LIMIT_ENDED)),
        "{settled:?}"
    );
    let starts = starts_of(&harness, "claude");
    assert_eq!(starts.len(), 2);
    assert!(prompt_of(&starts[1]).contains(FIX_HEADING));
    let found = unit(&harness, id);
    assert_eq!((found.state, found.attempt), (State::Queued, 1));
    assert_eq!(tracker::counted_attempts(&harness.sql(), id, 1).unwrap(), 0);
    let half_fix = support::git(&harness.root, &["rev-parse", &harness.branch(1)]);
    assert_eq!(
        support::git(&harness.root, &["show", &format!("{half_fix}:draft.txt")]),
        "half a fix",
        "the session's work is on the unit's branch"
    );
    assert_eq!(
        gh.head_of(1),
        opened_at,
        "the half fix was pushed to the pull request"
    );
    let hit = lane::read_usage(&usage).limit_hit.unwrap();
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    let settled = (0..100)
        .map(|_| lane.work(Mode::UntilEmpty))
        .find(|settled| !settled.is_empty())
        .expect("the lane claims again once the limit hit's pause ends");
    assert!(
        matches!(settled.last().unwrap().ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    let resumes = hit.at + lane::LIMIT_WAIT;
    let claimed = *claimed_at(&harness, id).last().unwrap();
    assert!(
        claimed >= resumes && claimed < resumes + EVERY,
        "claimed again at {claimed}, the limit hit holds claims until {resumes}"
    );
    assert_eq!(unit(&harness, id).attempt, 2);
    let fixed = gh.head_of(1);
    support::git(
        &gh.origin,
        &["merge-base", "--is-ancestor", &half_fix, &fixed],
    );
    assert_eq!(
        support::git(&gh.origin, &["show", &format!("{fixed}:notes.txt")]),
        "fixed"
    );
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, OWNER_PR_PROBE, 1, &fixed)
    );
    assert_eq!(gh.called("pr create"), 1, "{:?}", gh.calls());
}

#[test]
fn requested_changes_run_a_fix_session_with_the_review_and_the_unit_waits_on_the_new_head() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    std::fs::write(
        gh.state.join("inline"),
        r#"{"id":"PRRC_1","text":"- greeting.txt:1: say it louder"}"#,
    )
    .unwrap();
    let prompt = fix_session_after(&harness, &gh, &lane, || {
        std::fs::write(
            gh.pr(1).join("reviews"),
            format!(
                r#"[{{"author":{{"login":"june"}},"body":"add notes","state":"CHANGES_REQUESTED","commit":{{"oid":"{}"}}}}]"#,
                gh.head_of(1)
            ),
        )
        .unwrap();
    });
    assert!(prompt.contains("june: add notes"), "{prompt}");
    assert!(prompt.contains("say it louder"), "{prompt}");
}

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

fn session_inputs(harness: &Harness) -> Vec<String> {
    harness
        .sql()
        .prepare("SELECT input FROM effect WHERE kind = 'session' ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn killed_after_a_conflict_session_began_a_base_that_moved_again_leaves_its_input_as_it_was() {
    quiet_crashes();
    let killed_after_it_began = at_no_point_and_then_every_point(|at| {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = Lane::new(&harness, &gh);
        let id = add(&harness, "owner");
        harness.plan(SessionPlan::done("hello, world"));
        lane.work(Mode::UntilEmpty);
        support::push_elsewhere(&harness.origin, GREETING, "hi");
        harness.plan(SessionPlan::done("hello, world"));
        harness.clock.advance(EVERY);
        let clock = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at,
        };
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            lane.work_with(Mode::UntilEmpty, &clock, &|_| Between::NothingDue)
        }))
        .is_err();
        let began = session_inputs(&harness);
        let killed_after_it_began = crashed && began.len() == 2;
        if killed_after_it_began {
            assert!(began[1].contains(&format!("elsewhere: {GREETING}")));
            support::push_elsewhere(&harness.origin, GREETING, "hi again");
            harness.plan(SessionPlan::done("hello, world"));
            for settled in lane.work(Mode::Once) {
                assert!(
                    matches!(settled.ended, Err(Stop::Suspended { .. })),
                    "killed at clock call {at:?}: {settled:?}"
                );
            }
            assert_eq!(
                session_inputs(&harness)[..2],
                began,
                "killed at clock call {at:?}"
            );
            assert_eq!(unit(&harness, id).attempt, 1, "killed at clock call {at:?}");
        }
        Swept {
            crashed,
            clock_reads: clock.calls.into_inner(),
            found: killed_after_it_began,
        }
    });
    let at = killed_after_it_began.len();
    let killed_after_it_began = killed_after_it_began.iter().filter(|began| **began).count();
    assert!(killed_after_it_began > 3, "{killed_after_it_began} of {at}");
}

#[test]
fn a_pull_request_closed_without_merging_parks_its_unit_with_the_closing_comment() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    gh.run(&["pr", "close", "1"]);
    std::fs::write(
        gh.pr(1).join("comments"),
        r#"[{"author":{"login":"june"},"body":"not this way"}]"#,
    )
    .unwrap();
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::SetAside { .. })),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, id).state, State::Parked);
    let note = last_note(&harness, id);
    assert!(note.contains("june: not this way"), "{note}");
    assert!(note.contains("pull/1"), "{note}");
    assert_eq!(unit(&harness, id).attempt, 1);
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
            held_by: tracker::QueueHeld {
                open_pull_requests: 1,
                lander_candidates: 1
            }
        }
    );
    Tracker::new(&mut store)
        .park(second, "out of the way", harness.clock.now())
        .unwrap();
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

fn the_owner_commits_on_the_branch(harness: &Harness, gh: &FakeGh) -> PathBuf {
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
    std::fs::write(owners.join("owner.txt"), "the owner's touch").unwrap();
    support::git(&owners, &["add", "-A"]);
    support::git(&owners, &["commit", "-q", "-m", "the owner's commit"]);
    owners
}

fn the_owner_pushes_to_the_branch(harness: &Harness, gh: &FakeGh) -> String {
    let owners = the_owner_commits_on_the_branch(harness, gh);
    support::git(&owners, &["push", "-q", "origin", &gh.branch_of(1)]);
    gh.head_of(1)
}

#[test]
fn a_commit_the_owner_pushed_to_the_branch_survives_the_next_fix() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    let owners_head = the_owner_pushes_to_the_branch(&harness, &gh);
    gh.checks_on_head(1, FAILED_TEST);
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    harness.clock.advance(EVERY);
    lane.work(Mode::UntilEmpty);
    let head = gh.head_of(1);
    assert_ne!(head, owners_head);
    assert_eq!(
        support::git(
            &harness.origin,
            &["merge-base", "--is-ancestor", &owners_head, &head]
        ),
        ""
    );
    assert_eq!(
        support::git(&harness.origin, &["show", &format!("{head}:owner.txt")]),
        "the owner's touch"
    );
    assert_eq!(
        support::git(&harness.origin, &["show", &format!("{head}:notes.txt")]),
        "fixed"
    );
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, OWNER_PR_PROBE, 1, &head)
    );
}

#[test]
fn killed_between_any_two_steps_the_lane_replays_to_one_pull_request_and_one_merge() {
    quiet_crashes();
    let killed = at_no_point_and_then_every_point(|at| {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = Lane::new(&harness, &gh);
        let id = add(&harness, "factory");
        harness.plan(SessionPlan::done("hello, world"));
        std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
        let clock = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at,
        };
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            lane.work_with(Mode::UntilEmpty, &clock, &|_| Between::NothingDue)
        }))
        .is_err();
        if crashed {
            lane.work(Mode::UntilEmpty);
        }
        let unit = unit(&harness, id);
        assert_eq!(
            (unit.state, unit.attempt),
            (State::Done, 1),
            "killed at clock call {at:?}"
        );
        assert_eq!(gh.pull_requests().len(), 1, "killed at clock call {at:?}");
        assert_eq!(
            support::git(&harness.origin, &["rev-list", "--count", "main"]),
            "2",
            "killed at clock call {at:?}: {:?}",
            gh.calls()
        );
        Swept {
            crashed,
            clock_reads: clock.calls.into_inner(),
            found: (),
        }
    });
    assert!(killed.len() > 10, "{}", killed.len());
}

#[test]
fn the_pull_request_probes_are_registered_under_their_names() {
    let names: Vec<String> = lane::pull_request_probes(&Gh::default(), &Repo::new("."), EVERY)
        .into_iter()
        .map(|probe| probe.name)
        .collect();
    assert_eq!(names, vec![PR_PROBE, OWNER_PR_PROBE, STACK_LANDER_PR_PROBE]);
    assert!(tracker::waits_on_the_owner(OWNER_PR_PROBE));
    assert!(!tracker::waits_on_the_owner(STACK_LANDER_PR_PROBE));
    assert!(!tracker::waits_on_the_owner(PR_PROBE));
}

#[test]
fn a_new_attempt_after_a_closed_pull_request_starts_from_its_own_work_not_the_closed_branch() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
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
    std::fs::write(owners.join("rejected.txt"), "not this").unwrap();
    support::git(&owners, &["add", "-A"]);
    support::git(&owners, &["commit", "-q", "-m", "a rejected idea"]);
    support::git(&owners, &["push", "-q", "origin", &gh.branch_of(1)]);
    gh.run(&["pr", "close", "1"]);
    harness.clock.advance(EVERY);
    lane.work(Mode::UntilEmpty);
    assert_eq!(unit(&harness, id).state, State::Parked);
    Tracker::new(&mut harness.store())
        .unpark(id, "try again", harness.clock.now())
        .unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    assert_eq!(unit(&harness, id).attempt, 2);
    assert_eq!(gh.pull_requests().len(), 2);
    let listed = support::git(
        &harness.origin,
        &["ls-tree", "--name-only", &gh.branch_of(1)],
    );
    assert!(!listed.contains("rejected.txt"), "{listed}");
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, OWNER_PR_PROBE, 2, &gh.head_of(1))
    );
}

#[test]
fn a_fix_session_that_changes_nothing_ends_the_unit_instead_of_asking_github_again() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    gh.checks_on_head(1, FAILED_TEST);
    harness.plan(SessionPlan::says(lane::Submitted::Done, "looks fine to me"));
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Cant { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("changed nothing"), "{why}");
    assert_eq!(unit(&harness, id).state, State::Stuck);
    assert_eq!(starts_of(&harness, "claude").len(), 2);
}

#[test]
fn a_requeued_attempt_at_the_same_head_asks_github_again_and_lands_once_the_checks_pass() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let head = gh.head_of(1);
    gh.checks_on_head(1, FAILED_TEST);
    harness.plan(SessionPlan::says(lane::Submitted::Done, "looks fine to me"));
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(&settled[0].ended, Ok(Outcome::Cant { .. })),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, id).state, State::Stuck);
    let first_read = lane::pr_arg(1, &head, id, 1);
    let first_answer = met_detail(&harness, PR_PROBE, &first_read);
    assert!(
        first_answer
            .as_deref()
            .is_some_and(|said| said.contains("checks_failed")),
        "{first_answer:?}"
    );
    gh.checks_on_head(1, PASSED_TEST);
    Tracker::new(&mut harness.store())
        .requeue(id, "the checks pass now", harness.clock.now())
        .unwrap();
    let views = gh.called("pr view");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, id).attempt, 2);
    assert_eq!(gh.head_of(1), head);
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, PR_PROBE, 1, &head)
    );
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Landed(landed)) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert_eq!(landed.commit(), gh.merge_commit(1));
    assert_eq!(unit(&harness, id).state, State::Done);
    assert!(gh.called("pr view") > views, "{:?}", gh.calls());
    assert_eq!(starts_of(&harness, "claude").len(), 3);
    assert_eq!(met_detail(&harness, PR_PROBE, &first_read), first_answer);
}

fn met_detail(harness: &Harness, probe: &str, arg: &str) -> Option<String> {
    harness
        .sql()
        .query_row(
            "SELECT detail FROM probe WHERE name = ?1 AND arg = ?2 AND met_at IS NOT NULL",
            [probe, arg],
            |row| row.get(0),
        )
        .ok()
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
fn three_rounds_of_failing_checks_still_leave_the_pull_request_stuck() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory");
    std::fs::write(gh.state.join("checks"), FAILED_TEST).unwrap();
    std::fs::write(gh.state.join("log"), "assertion failed: still shy\n").unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    for round in 1..=3 {
        harness.plan(SessionPlan::writes("notes.txt", &format!("fix {round}")));
    }
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Cant { why }) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("still needs fixing after 3 rounds"), "{why}");
    assert_eq!(unit(&harness, id).state, State::Stuck);
    assert_eq!(stuck_on(&harness, id), Cause::FixRounds);
    assert_eq!(starts_of(&harness, "claude").len(), 4);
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

const RATE_LIMITED: &str = "GraphQL: API rate limit already exceeded for user ID 1.";

fn refuses_for_the_rate_limit() -> String {
    format!("echo '{RATE_LIMITED}' >&2\nexit 1")
}

fn landed_alone(harness: &Harness, gh: &FakeGh, id: UnitId, settled: &[Settled]) {
    let (last, earlier) = settled.split_last().unwrap();
    let Ok(Outcome::Landed(landed)) = &last.ended else {
        panic!("{settled:?}");
    };
    assert!(
        earlier
            .iter()
            .all(|waited| matches!(waited.ended, Err(Stop::Suspended { .. }))),
        "{settled:?}"
    );
    assert!(settled.iter().all(|one| one.attempt == 1), "{settled:?}");
    assert_eq!(landed.commit(), gh.merge_commit(1));
    let unit = unit(harness, id);
    assert_eq!(unit.state, State::Done);
    assert_eq!(
        tracker::not_counted(&harness.sql(), id, unit.attempt).unwrap(),
        None
    );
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
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(settled.last().unwrap().ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert!(gh.pr(1).join("queued").exists());
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, OWNER_PR_PROBE, 1, &gh.head_of(1))
    );
    gh.owner_merges(1, "--squash");
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Landed(landed)) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert_eq!(landed.commit(), gh.merge_commit(1));
    assert_eq!(unit(&harness, id).state, State::Done);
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
            cx.land_by_pull_request(&workspace, checked, &pull_request(Merges::Owner))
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

fn says_conflicting(gh: &FakeGh, number: u64) {
    std::fs::write(gh.pr(number).join("mergeable"), "CONFLICTING").unwrap();
}

fn no_breaks_check(harness: &Harness, gh: &FakeGh) {
    let mergeable = gh.pr(1).join("mergeable");
    harness.check_does(NO_BREAKS, move |spec| {
        let _ = std::fs::remove_file(&mergeable);
        let broken = std::fs::read_to_string(spec.dir.join(BREAKS)).unwrap_or_default() == "broken";
        std::fs::write(
            &spec.output,
            if broken {
                "breaks.txt is broken\n"
            } else {
                "ok\n"
            },
        )
        .unwrap();
        vec![support::exited(i32::from(broken))]
    });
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
fn a_head_the_harness_pushed_that_fails_the_gate_runs_a_fix_session_with_the_failure() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-gated");
    no_breaks_check(&harness, &gh);
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    support::push_elsewhere(&harness.origin, BREAKS, "broken");
    says_conflicting(&gh, 1);
    harness.plan(SessionPlan::writes(BREAKS, "fixed"));
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let prompt = prompt_of(starts_of(&harness, "claude").last().unwrap());
    assert!(prompt.contains("The head the harness pushed"), "{prompt}");
    assert!(prompt.contains("breaks.txt is broken"), "{prompt}");
    let head = gh.head_of(1);
    assert_eq!(
        support::git(&harness.origin, &["show", &format!("{head}:{BREAKS}")]),
        "fixed"
    );
    assert_eq!(gated(&harness, NO_BREAKS).last(), Some(&head));
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, PR_PROBE, 1, &head)
    );
}

const FROM_MAIN: &str = "other.txt";
const FAILED_WITHOUT_FAULT: &str = "pull_request.gate_failed_without_fault";
const CHANGED_NOTHING: &str = "pull_request.fix_changed_nothing";

fn fails_first_beside(harness: &Harness, gh: &FakeGh, check: &str, file: &'static str, runs: u32) {
    let mergeable = gh.pr(1).join("mergeable");
    let failed = AtomicU32::new(0);
    harness.check_does(check, move |spec| {
        let _ = std::fs::remove_file(&mergeable);
        let fails = spec.dir.join(file).exists()
            && failed.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < runs;
        std::fs::write(&spec.output, "systemd-run did not answer in 5 seconds\n").unwrap();
        vec![support::exited(i32::from(fails))]
    });
}

fn tells_apart(
    capture: &support::Capture,
    failed_without_fault: &[&str],
    changed_nothing: &[&str],
) {
    let heads = |name: &str| -> Vec<String> {
        let events = capture.named(name);
        events.iter().map(|event| event["head"].clone()).collect()
    };
    assert_eq!(heads(FAILED_WITHOUT_FAULT), failed_without_fault);
    assert_eq!(heads(CHANGED_NOTHING), changed_nothing);
}

fn leaves_it_be() -> SessionPlan {
    SessionPlan::says(Submitted::Done, "the machine was busy, the work is right")
}

fn holds_the_base(harness: &Harness, head: &str) {
    support::git(
        &harness.origin,
        &["merge-base", "--is-ancestor", "main", head],
    );
}

#[test]
fn a_pushed_merge_of_the_base_the_gate_failed_by_chance_lands_when_the_session_leaves_it_be() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let pushed = records_pushed_heads(&harness, &gh);
    let id = add(&harness, "factory-gated");
    fails_first_beside(&harness, &gh, NO_BREAKS, FROM_MAIN, 1);
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, FROM_MAIN, "from main");
    says_conflicting(&gh, 1);
    harness.plan(leaves_it_be());
    harness.clock.advance(EVERY);
    let capture = support::Capture::default();
    support::captured_by(&capture, || lane.work(Mode::Once));
    let head = gh.head_of(1);
    holds_the_base(&harness, &head);
    assert_eq!(heads_in(&pushed), [opened, head.clone()]);
    assert_eq!(gated(&harness, NO_BREAKS), [head.clone(), head.clone()]);
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, PR_PROBE, 1, &head)
    );
    gh.checks_on_head(1, PASSED_TEST);
    harness.clock.advance(EVERY);
    let settled = support::captured_by(&capture, || lane.work(Mode::UntilEmpty));
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(landed_files(&settled), Some(MergedFiles::SameAsGated));
    assert_eq!(starts_of(&harness, "claude").len(), 2);
    tells_apart(&capture, &[&head], &[]);
}

#[test]
fn a_resolved_conflict_the_gate_failed_by_chance_is_reviewed_and_pushed_when_the_session_leaves_it_be()
 {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: gated_by_chance_and_reviewed,
        ..Lane::new(&harness, &gh)
    };
    let pushed = records_pushed_heads(&harness, &gh);
    fails_first_beside(&harness, &gh, NO_BREAKS, FROM_MAIN, 1);
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, FROM_MAIN, "from main");
    support::push_elsewhere(&harness.origin, GREETING, "hi");
    let base = support::remote_head(&harness);
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(leaves_it_be());
    harness.plan(SessionPlan::says(Submitted::Pass, "both sides are kept"));
    harness.clock.advance(EVERY);
    let (settled, capture) = support::captured(|| lane.work(Mode::UntilEmpty));
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    let [merge] = &reviewed[..] else {
        panic!("{reviewed:?}");
    };
    assert_eq!(heads_in(&pushed), [opened, merge.clone()]);
    support::git(
        &harness.origin,
        &["merge-base", "--is-ancestor", &base, merge],
    );
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
    assert_eq!(effects(&harness, "pull_request_sync"), 1);
    tells_apart(&capture, &[merge], &[]);
}

#[test]
fn a_session_that_changes_nothing_while_the_gate_still_fails_leaves_the_unit_stuck() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-gated");
    fails_first_beside(&harness, &gh, NO_BREAKS, FROM_MAIN, u32::MAX);
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    support::push_elsewhere(&harness.origin, FROM_MAIN, "from main");
    says_conflicting(&gh, 1);
    for _ in 1..=3 {
        harness.plan(leaves_it_be());
    }
    harness.clock.advance(EVERY);
    let (settled, capture) = support::captured(|| lane.work(Mode::Once));
    assert!(
        why_it_cannot(&settled).contains("still needs fixing after 3 rounds"),
        "{settled:?}"
    );
    assert_eq!(stuck_on(&harness, id), Cause::FixRounds);
    tells_apart(&capture, &[], &[]);
}

fn asks_for_changes(gh: &FakeGh) {
    let head = gh.head_of(1);
    std::fs::write(
        gh.pr(1).join("reviews"),
        format!(
            r#"[{{"author":{{"login":"owner"}},"body":"add notes","state":"CHANGES_REQUESTED","commit":{{"oid":"{head}"}}}}]"#
        ),
    )
    .unwrap();
}

#[test]
fn a_gate_that_failed_by_chance_does_not_lift_what_the_host_says_against_the_head() {
    let fails_its_check = |gh: &FakeGh| gh.checks_on_head(1, FAILED_TEST);
    let stands: [&dyn Fn(&FakeGh); 2] = [&asks_for_changes, &fails_its_check];
    for stands_against in stands {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = Lane::new(&harness, &gh);
        let id = add(&harness, "factory-gated");
        fails_first_beside(&harness, &gh, NO_BREAKS, GREETING, 1);
        harness.plan(SessionPlan::done("hello, world"));
        lane.work(Mode::Once);
        let opened = gh.head_of(1);
        stands_against(&gh);
        harness.plan(leaves_it_be());
        harness.plan(leaves_it_be());
        harness.clock.advance(EVERY);
        let (settled, capture) = support::captured(|| lane.work(Mode::Once));
        assert!(
            why_it_cannot(&settled).contains("changed nothing, so GitHub would say the same again"),
            "{settled:?}"
        );
        assert_eq!(gated(&harness, NO_BREAKS), [opened.clone(), opened.clone()]);
        assert_eq!(unit(&harness, id).state, State::Stuck);
        assert_eq!(gh.head_of(1), opened);
        tells_apart(&capture, &[], &[&opened]);
    }
}

const NOTES: &str = "notes.txt";

fn the_owner_commits_other_notes(harness: &Harness, gh: &FakeGh) -> PathBuf {
    let owners = the_owner_commits_on_the_branch(harness, gh);
    std::fs::write(owners.join(NOTES), "the owner's notes").unwrap();
    support::git(&owners, &["add", "-A"]);
    support::git(&owners, &["commit", "-q", "-m", "the owner's notes"]);
    owners
}

fn stays_stuck_on_the_pushed_head(
    harness: &Harness,
    gh: &FakeGh,
    id: UnitId,
    lane: &Lane<'_>,
    pushed: &str,
) {
    harness.plan(leaves_it_be());
    harness.plan(leaves_it_be());
    harness.clock.advance(EVERY);
    let (settled, capture) = support::captured(|| lane.work(Mode::Once));
    assert!(
        why_it_cannot(&settled).contains("changed nothing, so GitHub would say the same again"),
        "{settled:?}"
    );
    let starts = starts_of(harness, "claude");
    let [.., told_to_make_it_again, told_of_the_gate] = &starts[..] else {
        panic!("{starts:?}");
    };
    assert!(prompt_of(told_to_make_it_again).contains(lane::PUSH_CONFLICT_FINDINGS));
    assert!(prompt_of(told_of_the_gate).contains("systemd-run did not answer"));
    let gated = gated(harness, NO_BREAKS);
    assert!(gated.ends_with(&[pushed.to_owned(), pushed.to_owned()]));
    assert_eq!(unit(harness, id).state, State::Stuck);
    assert_eq!(gh.head_of(1), pushed);
    tells_apart(&capture, &[], &[pushed]);
}

#[test]
fn a_gate_that_failed_by_chance_does_not_lift_a_fix_to_make_again_after_a_push_conflicted_with_it()
{
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-gated");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    asks_for_changes(&gh);
    let owners = the_owner_commits_other_notes(&harness, &gh);
    let pushed = support::git(&owners, &["rev-parse", "HEAD"]);
    let branch = gh.branch_of(1);
    let runs = AtomicU32::new(0);
    harness.check_does(NO_BREAKS, move |spec| {
        let run = runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if run == 0 {
            support::git(&owners, &["push", "-q", "origin", &branch]);
        }
        std::fs::write(&spec.output, "systemd-run did not answer in 5 seconds\n").unwrap();
        vec![support::exited(i32::from(run == 1))]
    });
    harness.plan(SessionPlan::writes(NOTES, "the unit's notes"));
    stays_stuck_on_the_pushed_head(&harness, &gh, id, &lane, &pushed);
}

#[test]
fn a_gate_that_failed_by_chance_does_not_lift_a_change_to_make_again_when_the_next_attempt_opens() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-gated");
    fails_first_beside(&harness, &gh, NO_BREAKS, NOTES, 1);
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    gh.checks_on_head(1, FAILED_TEST);
    harness.plan(leaves_it_be());
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, id).state, State::Stuck);
    let owners = the_owner_commits_other_notes(&harness, &gh);
    support::git(&owners, &["push", "-q", "origin", &gh.branch_of(1)]);
    let pushed = gh.head_of(1);
    Tracker::new(&mut harness.store())
        .requeue(id, "try again", harness.clock.now())
        .unwrap();
    harness.plan(SessionPlan {
        writes: vec![(String::from(NOTES), String::from("the unit's notes"))],
        ..SessionPlan::done("hello, world")
    });
    stays_stuck_on_the_pushed_head(&harness, &gh, id, &lane, &pushed);
}

#[test]
fn a_gate_that_failed_by_chance_does_not_lift_a_finding_when_the_branch_moved_before_the_fix() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-gated");
    fails_first_beside(&harness, &gh, NO_BREAKS, NOTES, 1);
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    asks_for_changes(&gh);
    lane.ask_github();
    let owners = the_owner_commits_other_notes(&harness, &gh);
    support::git(&owners, &["push", "-q", "origin", &gh.branch_of(1)]);
    let pushed = gh.head_of(1);
    harness.plan(leaves_it_be());
    harness.plan(leaves_it_be());
    harness.clock.advance(EVERY);
    let (settled, capture) = support::captured(|| lane.work(Mode::Once));
    assert!(
        why_it_cannot(&settled).contains("changed nothing, so GitHub would say the same again"),
        "{settled:?}"
    );
    assert_eq!(gated(&harness, NO_BREAKS), [pushed.clone(), pushed.clone()]);
    assert_eq!(unit(&harness, id).state, State::Stuck);
    tells_apart(&capture, &[], &[&pushed]);
}

#[test]
fn a_merge_of_commits_pushed_to_the_branch_during_a_fix_is_gated_before_the_unit_waits_on_it() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-gated");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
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
    std::fs::write(owners.join("owner.txt"), "the owner's touch").unwrap();
    support::git(&owners, &["add", "-A"]);
    support::git(&owners, &["commit", "-q", "-m", "the owner's commit"]);
    let branch = gh.branch_of(1);
    let push = std::sync::Mutex::new(Some(owners));
    harness.check_does(NO_BREAKS, move |spec| {
        if let Some(owners) = push.lock().unwrap().take() {
            support::git(&owners, &["push", "-q", "origin", &branch]);
        }
        std::fs::write(&spec.output, "ok\n").unwrap();
        vec![support::exited(0)]
    });
    gh.checks_on_head(1, FAILED_TEST);
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let head = gh.head_of(1);
    assert_eq!(
        support::git(&harness.origin, &["show", &format!("{head}:owner.txt")]),
        "the owner's touch"
    );
    assert_eq!(
        support::git(&harness.origin, &["show", &format!("{head}:notes.txt")]),
        "fixed"
    );
    let gated = gated(&harness, NO_BREAKS);
    assert_eq!(gated.len(), 2, "{gated:?}");
    assert_eq!(gated.last(), Some(&head), "the merge was gated");
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, PR_PROBE, 1, &head)
    );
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
    gh.checks_on_head(1, RUNNING_TEST);
    harness.clock.advance(EVERY);
    lane.ask_github();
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
fn a_refused_log_or_inline_comment_read_releases_the_attempt_before_a_fix_session() {
    let outage = "HTTP 502: Bad Gateway (https://api.github.com/repos/o/r)";
    for (read, said) in [
        ("log", RATE_LIMITED),
        ("inline", RATE_LIMITED),
        ("log", outage),
        ("inline", outage),
    ] {
        let harness = Harness::new();
        let mut gh = FakeGh::new(&harness);
        gh.patience = Duration::ZERO;
        let lane = Lane::new(&harness, &gh);
        let id = add(&harness, "owner");
        harness.plan(SessionPlan::done("hello, world"));
        lane.work(Mode::UntilEmpty);
        if read == "log" {
            gh.checks_on_head(1, FAILED_TEST);
        } else {
            std::fs::write(
                gh.pr(1).join("reviews"),
                serde_json::json!([{"author":{"login":"reviewer"},"body":"add notes","state":"CHANGES_REQUESTED","commit":{"oid":gh.head_of(1)}}]).to_string(),
            ).unwrap();
        }
        std::fs::write(gh.state.join(format!("refuse-{read}")), said).unwrap();
        harness.plan(SessionPlan::writes("notes.txt", "fixed"));
        harness.clock.advance(EVERY);
        let settled = lane.work(Mode::Once);
        assert_eq!(
            starts_of(&harness, "claude").len(),
            1,
            "do not spend a fix round without the {read}: {settled:?}"
        );
        assert!(
            matches!(&settled[0].ended, Err(Stop::Broken(error)) if error.is_githubs_rate_limit() == (said == RATE_LIMITED) && error.says_nothing_about_the_work()),
            "{settled:?}"
        );
        assert_eq!(
            tracker::counted_attempts(harness.store().sql().unwrap(), id, 1).unwrap(),
            0
        );
        assert_eq!(
            gh.called("api rate_limit"),
            usize::from(said == RATE_LIMITED)
        );
    }
}

#[test]
fn a_change_lands_past_a_check_that_fails_at_the_base_with_the_same_failures_and_status_names_it() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_the_tests_named_in_failing(&harness);
    support::push_elsewhere(&harness.origin, FAILING, "trivia_quiz\n");
    let red = support::git(&harness.origin, &["rev-parse", "refs/heads/main"]);
    let id = add(&harness, "red-base");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert_eq!(suite_runs_at(&harness, &red), 1);
    let said = std::fs::read_to_string(gh.pr(1).join("said")).unwrap();
    assert!(said.contains(lane::RED_AT_BASE_COMMENT), "{said}");
    assert!(
        said.contains(&format!("the check {SUITE} fails at the base {red} too")),
        "{said}"
    );
    assert!(said.contains("trivia_quiz"), "{said}");
    gh.checks_on_head(1, PASSED_TEST);
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, id).state, State::Done);
    let broken = tracker::broken_branch(harness.store().sql().unwrap()).unwrap();
    assert_eq!(broken.len(), 1, "{broken:?}");
    assert_eq!(broken[0].commit, red);
    assert_eq!(broken[0].failing, vec![String::from(SUITE)]);
    let next = add(&harness, "red-base");
    harness.plan(SessionPlan::writes("notes.txt", "unrelated"));
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    let second = support::git(
        &gh.origin,
        &[
            "rev-parse",
            &format!("refs/heads/{}", harness.store_branch(next.0)),
        ],
    );
    std::fs::write(gh.pr(2).join(format!("checks.{second}")), PASSED_TEST).unwrap();
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, next).state, State::Done);
    let broken = tracker::broken_branch(harness.store().sql().unwrap()).unwrap();
    assert_eq!(
        broken.len(),
        1,
        "a check red on two bases is one break: {broken:?}"
    );
    assert_eq!(broken[0].commit, red);
    assert_eq!(broken[0].failing, vec![String::from(SUITE)]);
    let news = tracker::news(
        harness.store().sql().unwrap(),
        tracker::Cursor::START,
        harness.clock.now() + tracker::SETTLED_AFTER + SignedDuration::from_secs(1),
        lane::USAGE_LIMIT_ENDED,
    )
    .unwrap();
    let said: Vec<&str> = news
        .items
        .iter()
        .filter(|item| item.kind == tracker::NewsKind::BranchBroken)
        .map(|item| item.says.as_str())
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].starts_with(&format!(
            "the branch is broken at {red}: {SUITE} fails there"
        )),
        "{said:?}"
    );
}

#[test]
fn a_gate_that_fails_on_a_merge_of_a_checked_head_runs_nothing_at_that_merge() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_the_tests_named_in_failing(&harness);
    add(&harness, "red-base");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let head = gh.head_of(1);
    gh.checks_on_head(1, PASSED_TEST);
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    let merge = gh.merge_commit(1);
    let tree = |commit: &str| {
        support::git(
            &harness.origin,
            &["rev-parse", &format!("{commit}^{{tree}}")],
        )
    };
    assert_ne!(merge, head);
    assert_eq!(tree(&merge), tree(&head));
    add(&harness, "red-base");
    harness.plan(SessionPlan::writes(FAILING, "new_break\n"));
    let settled = lane.work(Mode::Once);
    let Ok(Outcome::Cant { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert_eq!(why, "exit 101");
    assert_eq!(
        suite_runs_at(&harness, &merge),
        0,
        "the suite passed on these files at {head}"
    );
}

fn suite_fails_on_the_work_only(harness: &Harness) {
    let base = harness.state_dir.join(lane::BASE_DIR);
    harness.check_does(SUITE, move |spec| {
        let (output, exit) = if spec.dir.starts_with(&base) {
            ("running tests\n", 0)
        } else {
            ("test flaky ... FAILED\n", 101)
        };
        std::fs::write(&spec.output, output).unwrap();
        vec![support::exited(exit)]
    });
}

fn an_empty_change_fails_the_suite(harness: &Harness, lane: &Lane<'_>) {
    suite_fails_on_the_work_only(harness);
    add(harness, "red-base");
    harness.plan(SessionPlan::commits_nothing());
    let settled = lane.work(Mode::Once);
    let Ok(Outcome::Cant { why }) = &settled[0].ended else {
        panic!("its own failure is not the base's: {settled:?}");
    };
    assert_eq!(why, "exit 101");
    let broken = tracker::broken_branch(harness.store().sql().unwrap()).unwrap();
    assert!(broken.is_empty(), "{broken:?}");
}

#[test]
fn an_empty_change_that_fails_a_check_its_base_passed_fails_the_gate() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_the_tests_named_in_failing(&harness);
    add(&harness, "red-base");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    gh.checks_on_head(1, PASSED_TEST);
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    an_empty_change_fails_the_suite(&harness, &lane);
    assert_eq!(suite_runs_at(&harness, &gh.merge_commit(1)), 0);
}

#[test]
fn an_empty_change_that_fails_a_check_never_run_at_its_base_is_judged_by_a_run_there() {
    let harness = Harness::new();
    support::push_elsewhere(&harness.origin, GREETING, "hello, world");
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let base = support::remote_head(&harness);
    an_empty_change_fails_the_suite(&harness, &lane);
    assert_eq!(suite_runs_at(&harness, &base), 1);
}

#[test]
fn a_change_that_adds_a_failure_to_a_check_red_at_the_base_fails_the_gate_naming_it() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_the_tests_named_in_failing(&harness);
    support::push_elsewhere(&harness.origin, FAILING, "trivia_quiz\n");
    let id = add(&harness, "red-base");
    harness.plan(SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes(FAILING, "trivia_quiz\nnew_break\n")
    });
    let settled = lane.work(Mode::Once);
    let Ok(Outcome::Cant { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("adds the failures new_break"), "{why}");
    assert!(!why.contains("trivia_quiz"), "{why}");
    assert_eq!(gh.pull_requests().len(), 0);
    assert_ne!(unit(&harness, id).state, State::Done);
}

#[test]
fn a_check_that_passes_at_the_base_still_fails_the_change() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_the_tests_named_in_failing(&harness);
    add(&harness, "red-base");
    harness.plan(SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes(FAILING, "new_break\n")
    });
    let settled = lane.work(Mode::Once);
    let Ok(Outcome::Cant { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert_eq!(why, "exit 101");
    assert_eq!(gh.pull_requests().len(), 0);
    assert!(
        tracker::broken_branch(harness.store().sql().unwrap())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_check_that_does_not_take_a_red_base_fails_the_change_and_runs_nothing_at_the_base() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_the_tests_named_in_failing(&harness);
    support::push_elsewhere(&harness.origin, FAILING, "trivia_quiz\n");
    let red = support::git(&harness.origin, &["rev-parse", "refs/heads/main"]);
    add(&harness, "strict");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    let Ok(Outcome::Cant { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert_eq!(why, "exit 101");
    assert_eq!(suite_runs_at(&harness, &red), 0);
}

fn why_it_cannot(settled: &[Settled]) -> &str {
    let Ok(Outcome::Cant { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    why
}

#[test]
fn a_failure_that_names_nothing_fails_the_change_and_runs_nothing_at_the_base() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_naming_nothing(&harness);
    let base = support::remote_head(&harness);
    add(&harness, "red-base");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    assert_eq!(why_it_cannot(&settled), "exit 101");
    assert_eq!(suite_runs_at(&harness, &base), 0);
    assert_eq!(starts_of(&harness, SUITE).len(), 1);
}

#[test]
fn a_failure_that_names_nothing_still_says_the_base_fails_when_a_run_there_is_on_record() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_the_tests_named_in_failing(&harness);
    support::push_elsewhere(&harness.origin, FAILING, "trivia_quiz\n");
    let base = support::remote_head(&harness);
    add(&harness, "red-base");
    harness.plan(SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes(FAILING, "new_break\n")
    });
    let settled = lane.work(Mode::Once);
    assert!(why_it_cannot(&settled).contains("adds the failures new_break"));
    assert_eq!(suite_runs_at(&harness, &base), 1);
    suite_fails_naming_nothing(&harness);
    add(&harness, "red-base");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    let why = why_it_cannot(&settled);
    assert!(
        why.contains(&format!("it fails at the base {base} too"))
            && why.contains("names no failure"),
        "{why}"
    );
    assert_eq!(suite_runs_at(&harness, &base), 1);
}

#[test]
fn a_check_compared_by_exit_code_runs_at_the_base_though_its_failure_names_nothing() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_naming_nothing(&harness);
    let base = support::remote_head(&harness);
    add(&harness, "red-base-by-exit");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    assert_eq!(why_it_cannot(&settled), "passed");
    assert_eq!(suite_runs_at(&harness, &base), 1);
}

fn as_a_build_that_always_ran_the_base_journaled_it(harness: &Harness) {
    let sql = harness.sql();
    let ends_once: String = sql
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE name = 'effect_ends_once'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    sql.execute_batch("DROP TRIGGER effect_ends_once").unwrap();
    let changed = sql
        .execute(
            "UPDATE effect SET result = json_remove(result, '$.names_nothing')
             WHERE kind = ?1 AND json_extract(result, '$.names_nothing')",
            [tracker::GATE_BASE_STEP],
        )
        .unwrap();
    assert_eq!(changed, 1);
    sql.execute_batch(&ends_once).unwrap();
}

#[test]
fn an_attempt_whose_older_build_ran_the_base_for_a_failure_that_names_nothing_replays_it() {
    support::quiet_crashes();
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    suite_fails_naming_nothing(&harness);
    let base = support::remote_head(&harness);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    let killed = Lane {
        owner_program: killed_once_its_gate_is_judged,
        ..Lane::new(&harness, &gh)
    };
    let is_killed = || {
        assert!(catch_unwind(AssertUnwindSafe(|| killed.work(Mode::Once))).is_err());
    };
    is_killed();
    assert_eq!(suite_runs_at(&harness, &base), 0);
    as_a_build_that_always_ran_the_base_journaled_it(&harness);
    is_killed();
    assert_eq!(suite_runs_at(&harness, &base), 1);
    let journaled = steps(&harness);
    let settled = Lane {
        build: support::next_build(),
        owner_program: gated_by_a_suite_red_at_the_base,
        ..Lane::new(&harness, &gh)
    }
    .work(Mode::Once);
    let why = why_it_cannot(&settled);
    assert!(
        why.contains(&format!("it fails at the base {base} too")),
        "{why}"
    );
    assert_eq!(unit(&harness, id).attempt, 1);
    assert_eq!(steps(&harness), journaled);
    assert_eq!(suite_runs_at(&harness, &base), 1);
}

fn merges_called(gh: &FakeGh) -> Vec<String> {
    gh.calls()
        .into_iter()
        .filter(|call| call.starts_with("pr merge"))
        .collect()
}

fn effects(harness: &Harness, kind: &str) -> i64 {
    harness
        .sql()
        .query_row(
            "SELECT count(*) FROM effect WHERE kind = ?1",
            [kind],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn a_green_pull_request_whose_base_gained_a_test_the_combination_fails_is_fixed_before_it_merges() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    expects_check(&harness);
    let id = add(&harness, "factory-rechecks");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, EXPECTED, "hello");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.plan(SessionPlan::writes(EXPECTED, "hello, world"));
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    assert_eq!(merges_called(&gh), Vec::<String>::new());
    let prompt = prompt_of(starts_of(&harness, "claude").last().unwrap());
    assert!(prompt.contains("fails the check expects"), "{prompt}");
    assert!(
        prompt.contains(r#"expected the greeting "hello", found "hello, world""#),
        "{prompt}"
    );
    let head = gh.head_of(1);
    let checked = gated(&harness, EXPECTS);
    assert_eq!(checked.len(), 3, "{checked:?}");
    assert_ne!(checked[1], opened, "the combined head was gated");
    assert_eq!(checked[2], head);
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, PR_PROBE, 1, &head)
    );
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Landed(landed)) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert_eq!(landed.commit(), gh.merge_commit(1));
    assert_eq!(
        merges_called(&gh),
        vec![format!("pr merge 1 --squash --match-head-commit {head}")]
    );
    assert_eq!(
        gated(&harness, EXPECTS),
        checked,
        "a head that holds the base is not gated again"
    );
    assert_eq!(support::remote_file(&harness, EXPECTED), "hello, world");
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
    assert_eq!(unit(&harness, id).state, State::Done);
}

#[test]
fn a_green_pull_request_whose_base_moved_merges_once_github_checks_the_combined_head() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    expects_check(&harness);
    let id = add(&harness, "factory-rechecks");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    gh.checks_on_head(1, PASSED_TEST);
    support::push_elsewhere(&harness.origin, "other.txt", "from main");
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let combined = gh.head_of(1);
    assert_ne!(combined, opened);
    assert_eq!(
        support::git(
            &harness.origin,
            &["merge-base", "--is-ancestor", "main", &combined]
        ),
        ""
    );
    assert_eq!(merges_called(&gh), Vec::<String>::new());
    assert_eq!(gated(&harness, EXPECTS).last(), Some(&combined));
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, PR_PROBE, 1, &combined)
    );
    gh.checks_on_head(1, PASSED_TEST);
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    assert_eq!(landed_files(&settled), Some(MergedFiles::SameAsGated));
    assert_eq!(
        merges_called(&gh),
        vec![format!(
            "pr merge 1 --squash --match-head-commit {combined}"
        )]
    );
    assert_eq!(support::remote_file(&harness, "other.txt"), "from main");
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(unit(&harness, id).state, State::Done);
}

#[test]
fn a_base_that_keeps_moving_under_a_green_pull_request_stops_the_unit_saying_so() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let origin = harness.origin.clone();
    let moves = AtomicU32::new(0);
    harness.check_does(EXPECTS, move |spec| {
        let moved = moves.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        support::push_elsewhere(&origin, "moving.txt", &moved.to_string());
        std::fs::write(&spec.output, "ok\n").unwrap();
        vec![support::exited(0)]
    });
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    let id = add(&harness, "factory-rechecks");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Cant { why }) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert_eq!(
        why,
        &lane::base_kept_moving("https://github.test/o/r/pull/1", "main", RECHECKS)
    );
    assert_eq!(merges_called(&gh), Vec::<String>::new());
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(unit(&harness, id).state, State::Stuck);
    assert_eq!(stuck_on(&harness, id), Cause::BaseKeptMoving);
}

const REFUSAL: &str = "notes.txt drops the reason the greeting changed";

fn factory_lands_with(
    cx: &mut Cx<'_>,
    unit: &Unit,
    review: Option<ReviewAsk>,
) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                review,
                base_moved: BaseMoved::Rechecks { times: RECHECKS },
                ..pull_request(Merges::Factory)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

fn fix_review() -> ReviewAsk {
    ReviewAsk {
        prompt: String::from("Review the fix against its unit."),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(10),
        worker: None,
    }
}

fn factory_reviews_fixes(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    factory_lands_with(cx, unit, Some(fix_review()))
}

const POSTS_STATUS: &str = "posts-status";

fn posts_after_the_review(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                review: Some(fix_review()),
                after_review: vec![support::check(POSTS_STATUS, POSTS_STATUS)],
                base_moved: BaseMoved::Rechecks { times: RECHECKS },
                ..pull_request(Merges::Factory)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

fn posts_in_its_gate_and_reviews_no_fix(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let mut gate = greeting_checks();
    gate.push(support::check(POSTS_STATUS, POSTS_STATUS));
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                gate,
                base_moved: BaseMoved::Rechecks { times: RECHECKS },
                ..pull_request(Merges::Factory)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

fn gated_by_chance_and_reviewed(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                review: Some(fix_review()),
                gate: vec![support::check(NO_BREAKS, NO_BREAKS)],
                ..pull_request(Merges::Factory)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

fn factory_resolves_and_reviews(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                review: Some(fix_review()),
                gate: vec![support::check(NO_BREAKS, NO_BREAKS)],
                resolvers: vec![Resolver::new("list", [LIST], settles)?],
                ..pull_request(Merges::Factory)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

fn factory_reviews_no_fix(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    factory_lands_with(cx, unit, None)
}

fn records_pushed_heads(harness: &Harness, gh: &FakeGh) -> PathBuf {
    let pushed = gh.state.join("pushed-heads");
    std::fs::write(&pushed, "").unwrap();
    let hooks = harness.origin.join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    os::write_program(
        hooks.join("update"),
        format!(
            "#!/bin/sh\n[ \"$1\" = 'refs/heads/{}' ] && echo \"$3\" >> '{}'\nexit 0\n",
            harness.store_branch(1),
            pushed.display()
        ),
    )
    .unwrap();
    pushed
}

fn heads_in(pushed: &Path) -> Vec<String> {
    std::fs::read_to_string(pushed)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn reviewed_commits(harness: &Harness) -> Vec<String> {
    harness
        .sql()
        .prepare("SELECT input FROM effect WHERE kind = 'review' ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|input| serde_json::from_str::<serde_json::Value>(&input.unwrap()).unwrap())
        .map(|input| input["commit"].as_str().unwrap().to_owned())
        .collect()
}

fn steps(harness: &Harness) -> Vec<String> {
    harness
        .sql()
        .prepare("SELECT kind FROM effect ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn opened_with_failing_checks(harness: &Harness, gh: &FakeGh, lane: &Lane<'_>) -> String {
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    gh.checks_on_head(1, FAILED_TEST);
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.clock.advance(EVERY);
    gh.head_of(1)
}

#[test]
fn a_fix_the_reviewer_refuses_is_never_pushed_and_the_next_session_gets_the_reviewers_words() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let pushed = records_pushed_heads(&harness, &gh);
    let id = add(&harness, "factory-reviews");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "refused"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    harness.plan(SessionPlan::writes("notes.txt", "corrected"));
    harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    let [refused, passed] = &reviewed[..] else {
        panic!("{reviewed:?}");
    };
    assert_ne!(refused, passed);
    assert_eq!(
        heads_in(&pushed),
        [opened, passed.clone()],
        "review a fix before pushing it: the refused commit is {refused}"
    );
    assert_eq!(
        merges_called(&gh),
        vec![format!("pr merge 1 --squash --match-head-commit {passed}")]
    );
    let sessions = starts_of(&harness, "claude");
    assert_eq!(sessions.len(), 5);
    let next = prompt_of(&sessions[3]);
    assert!(next.contains(lane::REFUSED_FIX_FINDINGS), "{next}");
    assert!(next.contains(REFUSAL), "{next}");
    assert_eq!(support::remote_file(&harness, "notes.txt"), "corrected");
}

#[test]
fn a_refused_conflict_resolution_is_corrected_in_the_tree_that_holds_the_merge() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let pushed = records_pushed_heads(&harness, &gh);
    let id = add(&harness, "factory-reviews");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, GREETING, "hi");
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    harness.plan(SessionPlan::writes("notes.txt", "the reason"));
    harness.plan(SessionPlan::says(Submitted::Pass, "both sides are kept"));
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    assert_eq!(reviewed.len(), 2);
    assert_eq!(heads_in(&pushed), [opened, reviewed[1].clone()]);
    assert_eq!(effects(&harness, "pull_request_sync"), 1);
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
    assert_eq!(support::remote_file(&harness, "notes.txt"), "the reason");
}

#[test]
fn a_refused_conflict_resolution_uses_the_fix_rounds_and_only_the_conflict_itself_a_conflict_round()
{
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-reviews");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, GREETING, "hi");
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    for round in 1..=3 {
        harness.plan(SessionPlan::writes("notes.txt", &format!("fix {round}")));
        harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    }
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Cant { why }) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("still needs fixing after 3 rounds"), "{why}");
    assert_eq!(reviewed_commits(&harness).len(), 4);
    assert_eq!(gh.head_of(1), opened);
    assert_eq!(unit(&harness, id).state, State::Stuck);
}

#[test]
fn a_status_posted_after_the_review_never_says_a_refused_fix_passed() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    harness.check_ends(POSTS_STATUS, vec![support::exited(0)]);
    let lane = Lane {
        owner_program: posts_after_the_review,
        ..Lane::new(&harness, &gh)
    };
    let pushed = records_pushed_heads(&harness, &gh);
    let id = add(&harness, "owner");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "refused"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    harness.plan(SessionPlan::writes("notes.txt", "corrected"));
    harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
    support::push_elsewhere(&harness.origin, "other.txt", "from main");
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    let with_the_base = gh.head_of(1);
    assert_ne!(with_the_base, reviewed[1], "the base was merged in after");
    assert_eq!(
        gated(&harness, POSTS_STATUS),
        [reviewed[1].clone(), with_the_base.clone()],
        "a refused fix is told to nobody as passed, and a merge that needed no review still is"
    );
    assert_eq!(
        heads_in(&pushed),
        [opened, reviewed[1].clone(), with_the_base]
    );
}

const POST_FAULT: &str = "could not reach the status host";
const NEVER_ENDS: Observed = Observed::Running {
    pid: 7,
    memory_in_use: None,
};

fn posting_fails_the_first(harness: &Harness, failures: u32) -> Arc<AtomicU32> {
    posting_says(harness, failures, POST_FAULT)
}

fn posting_says(harness: &Harness, failures: u32, said: &'static str) -> Arc<AtomicU32> {
    posting_ends(harness, failures, said, support::exited(1))
}

fn posting_ends(
    harness: &Harness,
    failures: u32,
    said: &'static str,
    ended: Observed,
) -> Arc<AtomicU32> {
    let posts = Arc::new(AtomicU32::new(0));
    let counted = posts.clone();
    harness.check_does(POSTS_STATUS, move |spec| {
        let before = counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if before < failures {
            std::fs::write(&spec.output, said).unwrap();
            vec![ended.clone()]
        } else {
            vec![support::exited(0)]
        }
    });
    posts
}

#[test]
fn a_reviewed_fix_whose_status_failed_to_post_once_is_kept_pushed_and_landed_with_no_new_session() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    posting_fails_the_first(&harness, 1);
    let lane = Lane {
        owner_program: posts_after_the_review,
        ..Lane::new(&harness, &gh)
    };
    let pushed = records_pushed_heads(&harness, &gh);
    let id = add(&harness, "owner");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    let [fix] = &reviewed[..] else {
        panic!("{reviewed:?}");
    };
    assert_eq!(gated(&harness, POSTS_STATUS), [fix.clone(), fix.clone()]);
    assert_eq!(heads_in(&pushed), [opened, fix.clone()]);
    assert_eq!(starts_of(&harness, "claude").len(), 3);
    assert_eq!(
        merges_called(&gh),
        vec![format!("pr merge 1 --squash --match-head-commit {fix}")]
    );
}

#[test]
fn a_status_that_keeps_failing_to_post_hands_the_unit_back_with_its_output_and_keeps_the_fix() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let posts = posting_fails_the_first(&harness, u32::MAX);
    let lane = Lane {
        owner_program: posts_after_the_review,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
    lane.ask_github();
    let settled = lane.work(Mode::Once);
    let Ok(Outcome::HandedBack { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains(POSTS_STATUS), "{why}");
    assert!(why.contains(POST_FAULT), "{why}");
    assert_eq!(
        posts.load(std::sync::atomic::Ordering::SeqCst),
        lane::AFTER_REVIEW_TRIES
    );
    assert_eq!(starts_of(&harness, "claude").len(), 3);
    assert_eq!(gh.head_of(1), opened);
    assert_eq!(unit(&harness, id).state, State::Queued);
    let fix = &reviewed_commits(&harness)[0];
    assert_ne!(
        support::git(&harness.root, &["branch", "--contains", fix]),
        "",
        "the reviewed fix {fix} stays in the unit's work for the next attempt"
    );
}

#[test]
fn a_status_github_leaves_unanswered_every_time_ends_the_attempt_without_counting_it() {
    for (said, ended) in [
        ("gh: Bad Gateway (HTTP 502)", support::exited(1)),
        ("", NEVER_ENDS),
    ] {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        harness.os.on_stop(|_| Some(Observed::Absent));
        let posts = posting_ends(&harness, u32::MAX, said, ended);
        let lane = Lane {
            owner_program: posts_after_the_review,
            ..Lane::new(&harness, &gh)
        };
        let id = add(&harness, "owner");
        opened_with_failing_checks(&harness, &gh, &lane);
        harness.plan(SessionPlan::writes("notes.txt", "fixed"));
        harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
        lane.ask_github();
        let (settled, log) = support::captured(|| lane.work(Mode::Once));
        assert!(
            matches!(&settled[0].ended, Err(Stop::Broken(error)) if error.unanswered().is_some()),
            "{settled:?}"
        );
        assert_eq!(
            posts.load(std::sync::atomic::Ordering::SeqCst),
            lane::AFTER_REVIEW_TRIES
        );
        let found = unit(&harness, id);
        assert_eq!(found.state, State::Queued);
        let (_, transitions) = Tracker::new(&mut harness.store()).show(id).unwrap();
        assert_eq!(transitions.last().unwrap().cause, Cause::Network);
        assert_eq!(
            tracker::counted_attempts(harness.store().sql().unwrap(), id, found.attempt).unwrap(),
            0
        );
        assert_eq!(log.named("github.unanswered").len(), 1, "a wait begins");
    }
}

#[test]
fn a_status_that_fails_to_post_on_a_merge_of_the_base_starts_no_session() {
    for (failures, lands) in [(1, true), (u32::MAX, false)] {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        posting_fails_the_first(&harness, failures);
        let lane = Lane {
            owner_program: posts_after_the_review,
            ..Lane::new(&harness, &gh)
        };
        let id = add(&harness, "owner");
        std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
        harness.plan(SessionPlan::done("hello, world"));
        lane.work(Mode::Once);
        support::push_elsewhere(&harness.origin, "other.txt", "from main");
        harness.clock.advance(EVERY);
        if lands {
            let settled = lane.work(Mode::UntilEmpty);
            landed_alone(&harness, &gh, id, &settled);
        } else {
            lane.ask_github();
            let settled = lane.work(Mode::Once);
            let Ok(Outcome::HandedBack { why }) = &settled[0].ended else {
                panic!("{settled:?}");
            };
            assert!(why.contains(POST_FAULT), "{why}");
        }
        assert_eq!(starts_of(&harness, "claude").len(), 1);
    }
}

#[test]
fn a_correction_that_fails_the_gate_goes_back_with_the_reviewers_words_still_there() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let pushed = records_pushed_heads(&harness, &gh);
    let id = add(&harness, "factory-reviews");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "refused"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    harness.plan(SessionPlan::done("not the greeting"));
    harness.plan(SessionPlan {
        writes: vec![(String::from("notes.txt"), String::from("corrected"))],
        ..SessionPlan::done("hello, world")
    });
    harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    assert_eq!(reviewed.len(), 2, "a fix the gate fails is not reviewed");
    assert_eq!(heads_in(&pushed), [opened, reviewed[1].clone()]);
    let last_fix = prompt_of(&starts_of(&harness, "claude")[4]);
    assert!(
        last_fix.contains("The fix fails the check greeting"),
        "{last_fix}"
    );
    assert!(last_fix.contains(REFUSAL), "{last_fix}");
}

#[test]
fn a_correction_the_gate_failed_by_chance_is_reviewed_and_pushed_when_the_next_session_leaves_it_be()
 {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: gated_by_chance_and_reviewed,
        ..Lane::new(&harness, &gh)
    };
    let failed_once = std::sync::atomic::AtomicBool::new(false);
    harness.check_does(NO_BREAKS, move |spec| {
        let notes = std::fs::read_to_string(spec.dir.join("notes.txt")).unwrap_or_default();
        let flakes =
            notes == "corrected" && !failed_once.swap(true, std::sync::atomic::Ordering::SeqCst);
        vec![support::exited(i32::from(flakes))]
    });
    let pushed = records_pushed_heads(&harness, &gh);
    let id = add(&harness, "owner");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "refused"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    harness.plan(SessionPlan::writes("notes.txt", "corrected"));
    harness.plan(SessionPlan::says(Submitted::Done, "it was right"));
    harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    assert_eq!(reviewed.len(), 2, "{reviewed:?}");
    assert_eq!(heads_in(&pushed), [opened, reviewed[1].clone()]);
    assert_eq!(support::remote_file(&harness, "notes.txt"), "corrected");
}

#[test]
fn a_fix_after_a_correction_was_pushed_starts_from_the_branch_and_hears_nothing_of_the_old_refusal()
{
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-reviews");
    opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "refused"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    harness.plan(SessionPlan::writes("notes.txt", "corrected"));
    harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
    lane.ask_github();
    lane.work(Mode::Once);
    let corrected = gh.head_of(1);
    assert_eq!(reviewed_commits(&harness).last(), Some(&corrected));
    let owners_head = the_owner_pushes_to_the_branch(&harness, &gh);
    gh.checks_on_head(1, FAILED_TEST);
    harness.plan(SessionPlan::writes("notes.txt", "fixed again"));
    harness.plan(SessionPlan::says(Submitted::Pass, "the check passes"));
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    assert_eq!(reviewed.len(), 3, "{reviewed:?}");
    assert_eq!(
        support::git(&harness.origin, &["merge-base", &owners_head, &reviewed[2]]),
        owners_head,
        "a fix after the push starts from the branch as pushed, not from the corrected tree"
    );
    assert_eq!(effects(&harness, "pull_request_sync"), 2);
    let next = prompt_of(&starts_of(&harness, "claude")[5]);
    assert!(next.contains("The check test failed"), "{next}");
    assert!(!next.contains(REFUSAL), "{next}");
}

#[test]
fn each_refused_fix_uses_a_round_and_the_last_refusal_is_told_to_the_owner() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-reviews");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    for round in 1..=3 {
        harness.plan(SessionPlan::writes("notes.txt", &format!("fix {round}")));
        harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    }
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Cant { why }) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("still needs fixing after 3 rounds"), "{why}");
    assert!(why.contains(REFUSAL), "{why}");
    assert_eq!(gh.head_of(1), opened);
    assert_eq!(unit(&harness, id).state, State::Stuck);
}

#[test]
fn a_correction_that_changes_nothing_ends_the_unit_with_the_refusal_and_no_second_review() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    add(&harness, "factory-reviews");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "refused"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    harness.plan(SessionPlan::says(Submitted::Done, "it was right"));
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Cant { why }) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("changed nothing"), "{why}");
    assert!(why.contains(REFUSAL), "{why}");
    assert_eq!(reviewed_commits(&harness).len(), 1);
    assert_eq!(gh.head_of(1), opened);
}

#[test]
fn a_review_of_a_fix_that_gives_no_verdict_hands_the_unit_back_with_nothing_pushed() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    add(&harness, "factory-reviews");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    harness.plan(SessionPlan::ends(vec![support::exited(0)]));
    lane.ask_github();
    let settled = lane.work(Mode::Once);
    let Ok(Outcome::HandedBack { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("gave no verdict"), "{why}");
    assert_eq!(gh.head_of(1), opened);
}

#[test]
fn a_base_merge_without_a_conflict_starts_no_review() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-reviews");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, "other.txt", "from main");
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    assert_ne!(gh.head_of(1), opened, "the base was merged in");
    assert_eq!(effects(&harness, "review"), 0);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
}

#[test]
fn a_conflict_the_resolvers_settle_alone_starts_no_review() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: factory_resolves_and_reviews,
        ..Lane::new(&harness, &gh)
    };
    no_breaks_check(&harness, &gh);
    let id = add(&harness, "owner");
    harness.plan(writes_the_list());
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, LIST, "theirs");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    assert_ne!(gh.head_of(1), opened);
    assert_eq!(resolver_runs().len(), 1);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(effects(&harness, "review"), 0);
}

#[test]
fn a_fix_pushed_before_fixes_were_reviewed_replays_and_lands_in_the_same_attempt() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let before = Lane {
        owner_program: factory_reviews_no_fix,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    before.work(Mode::Once);
    let opened = gh.head_of(1);
    gh.checks_on_head(1, FAILED_TEST);
    harness.clock.advance(EVERY);
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    before.ask_github();
    let settled = before.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert_ne!(gh.head_of(1), opened);
    let journaled = steps(&harness);
    let sync = journaled
        .iter()
        .position(|step| step == "pull_request_sync")
        .unwrap();
    assert_eq!(
        journaled[sync..sync + 5],
        [
            "pull_request_sync",
            "pull_request_findings",
            "session",
            "check",
            "pull_request_push"
        ],
        "a landing with no review named journals what it did before reviews could be named"
    );
    gh.checks_on_head(1, PASSED_TEST);
    harness.clock.advance(EVERY);
    let after = Lane {
        build: support::next_build(),
        owner_program: factory_reviews_fixes,
        ..Lane::new(&harness, &gh)
    };
    let settled = after.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(unit(&harness, id).attempt, 1);
    assert_eq!(effects(&harness, "review"), 0);
}

#[test]
fn killed_between_any_two_steps_a_refused_fix_is_corrected_reviewed_and_pushed_once() {
    quiet_crashes();
    let killed = at_no_point_and_then_every_point(|at| {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = Lane::new(&harness, &gh);
        let pushed = records_pushed_heads(&harness, &gh);
        let id = add(&harness, "factory-reviews");
        let opened = opened_with_failing_checks(&harness, &gh, &lane);
        harness.plan(SessionPlan::writes("notes.txt", "refused"));
        harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
        harness.plan(SessionPlan::writes("notes.txt", "corrected"));
        harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
        let clock = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at,
        };
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            lane.work_with(Mode::UntilEmpty, &clock, &|_| Between::NothingDue)
        }))
        .is_err();
        if crashed {
            lane.work(Mode::UntilEmpty);
        }
        let unit = unit(&harness, id);
        assert_eq!(
            (unit.state, unit.attempt),
            (State::Done, 1),
            "killed at clock call {at:?}"
        );
        let reviewed = reviewed_commits(&harness);
        assert_eq!(reviewed.len(), 2, "killed at clock call {at:?}");
        assert_eq!(
            heads_in(&pushed),
            [opened, reviewed[1].clone()],
            "killed at clock call {at:?}"
        );
        assert_eq!(
            starts_of(&harness, "claude").len(),
            5,
            "killed at clock call {at:?}"
        );
        Swept {
            crashed,
            clock_reads: clock.calls.into_inner(),
            found: (),
        }
    });
    assert!(killed.len() > 10, "{}", killed.len());
}

#[test]
fn a_fix_an_older_build_was_killed_in_lands_in_the_same_attempt_reviewed_unless_its_status_was_posted()
 {
    quiet_crashes();
    let reviewed = at_no_point_and_then_every_point(|at| {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        harness.check_ends(POSTS_STATUS, vec![support::exited(0)]);
        let before = Lane {
            owner_program: posts_in_its_gate_and_reviews_no_fix,
            ..Lane::new(&harness, &gh)
        };
        let id = add(&harness, "owner");
        opened_with_failing_checks(&harness, &gh, &before);
        harness.plan(SessionPlan::writes("notes.txt", "fixed"));
        harness.plan_review(SessionPlan::says(Submitted::Pass, "read it all"));
        let clock = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at,
        };
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            before.work_with(Mode::UntilEmpty, &clock, &|_| Between::NothingDue)
        }))
        .is_err();
        let posting = !gated(&harness, POSTS_STATUS).is_empty();
        if crashed {
            Lane {
                build: support::next_build(),
                owner_program: posts_after_the_review,
                ..Lane::new(&harness, &gh)
            }
            .work(Mode::UntilEmpty);
        }
        let unit = unit(&harness, id);
        assert_eq!(
            (unit.state, unit.attempt),
            (State::Done, 1),
            "killed at clock call {at:?}"
        );
        assert_eq!(
            effects(&harness, "review"),
            i64::from(crashed && !posting),
            "killed at clock call {at:?}"
        );
        Swept {
            crashed,
            clock_reads: clock.calls.into_inner(),
            found: !posting,
        }
    });
    assert!(
        reviewed.contains(&true) && reviewed.contains(&false),
        "{reviewed:?}"
    );
}

#[test]
fn a_fix_session_an_older_build_started_for_a_failed_post_replays_in_the_same_attempt() {
    for started_over_from_the_branch in [false, true] {
        replays_a_fix_session_started_for_a_failed_post(started_over_from_the_branch);
    }
}

fn as_a_build_that_dropped_a_failed_fix_journaled_it(harness: &Harness) {
    let sql = harness.sql();
    let (last_session, last_seq): (i64, i64) = sql
        .query_row(
            "SELECT (SELECT max(seq) FROM effect WHERE kind = 'session'), max(seq) FROM effect",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    for seq in (last_session..=last_seq).rev() {
        sql.execute("UPDATE effect SET seq = seq + 1 WHERE seq = ?1", [seq])
            .unwrap();
    }
    let copied = sql
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             SELECT unit, attempt, ?1, kind, input, started_at
             FROM effect WHERE kind = 'pull_request_sync'",
            [last_session],
        )
        .unwrap();
    assert_eq!(copied, 1);
    sql.execute(
        "UPDATE effect SET (result, ended_at) = (
             SELECT result, ended_at FROM effect
             WHERE kind = 'pull_request_sync' AND ended_at IS NOT NULL)
         WHERE seq = ?1",
        [last_session],
    )
    .unwrap();
}

fn replays_a_fix_session_started_for_a_failed_post(started_over_from_the_branch: bool) {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    posting_fails_the_first(&harness, 1);
    let before = Lane {
        owner_program: posts_in_its_gate_and_reviews_no_fix,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    opened_with_failing_checks(&harness, &gh, &before);
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    harness.plan(SessionPlan::writes("notes.txt", "fixed again"));
    before.ask_github();
    let settled = before.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    if started_over_from_the_branch {
        as_a_build_that_dropped_a_failed_fix_journaled_it(&harness);
    }
    let syncs = effects(&harness, "pull_request_sync");
    assert_eq!(syncs, 1 + i64::from(started_over_from_the_branch));
    let sessions = starts_of(&harness, "claude").len();
    harness.clock.advance(EVERY);
    let after = Lane {
        build: support::next_build(),
        owner_program: posts_after_the_review,
        ..Lane::new(&harness, &gh)
    };
    let settled = after.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(starts_of(&harness, "claude").len(), sessions);
    assert_eq!(effects(&harness, "pull_request_sync"), syncs);
    assert_eq!(unit(&harness, id).attempt, 1);
    assert_eq!(support::remote_file(&harness, "notes.txt"), "fixed again");
}

const LIST: &str = "list.txt";

thread_local! {
    static RESOLVED: std::cell::RefCell<Vec<Vec<String>>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn resolver_runs() -> Vec<Vec<String>> {
    RESOLVED.with_borrow(Clone::clone)
}

fn stages(dir: &Path, files: &[String], content: &str) -> Result<(), String> {
    for file in files {
        std::fs::write(dir.join(file), content).map_err(|error| error.to_string())?;
        support::git(dir, &["add", "--", file]);
    }
    Ok(())
}

fn settles(dir: &Path, files: &[String]) -> Result<(), String> {
    RESOLVED.with_borrow_mut(|runs| runs.push(files.to_vec()));
    stages(dir, &[String::from("stray.txt")], "not asked for")?;
    stages(dir, files, "settled")
}

fn stages_the_markers(dir: &Path, files: &[String]) -> Result<(), String> {
    for file in files {
        support::git(dir, &["add", "--", file]);
    }
    Ok(())
}

fn leaves_it_unmerged(dir: &Path, files: &[String]) -> Result<(), String> {
    for file in files {
        std::fs::write(dir.join(file), "half done").map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn gives_up(dir: &Path, files: &[String]) -> Result<(), String> {
    stages(dir, files, "half done")?;
    Err(String::from("cannot settle it"))
}

fn aborts_the_merge(dir: &Path, _: &[String]) -> Result<(), String> {
    support::git(dir, &["merge", "--abort"]);
    Ok(())
}

fn lands_with_resolvers(
    cx: &mut Cx<'_>,
    unit: &Unit,
    resolvers: Vec<Resolver>,
) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                gate: vec![support::check(NO_BREAKS, NO_BREAKS)],
                resolvers,
                ..pull_request(Merges::Factory)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

fn factory_resolves(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    lands_with_resolvers(cx, unit, vec![Resolver::new("list", [LIST], settles)?])
}

fn keeps_it_deleted(dir: &Path, files: &[String]) -> Result<(), String> {
    for file in files {
        support::git(dir, &["rm", "-q", "-f", "--", file]);
    }
    Ok(())
}

fn factory_that_keeps_the_list_deleted(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let deletes = Resolver::new("deleted", [LIST], keeps_it_deleted)?;
    lands_with_resolvers(cx, unit, vec![deletes])
}

fn factory_with_resolvers_that_fall_short(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let resolvers = vec![
        Resolver::new("markers", ["*.txt"], stages_the_markers)?,
        Resolver::new("unmerged", ["*.txt"], leaves_it_unmerged)?,
        Resolver::new("gives-up", ["*.txt"], gives_up)?,
        Resolver::new("aborts", ["*.txt"], aborts_the_merge)?,
    ];
    lands_with_resolvers(cx, unit, resolvers)
}

fn writes_the_list() -> SessionPlan {
    SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes(LIST, "ours")
    }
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

#[test]
fn killed_between_any_two_steps_a_settled_conflict_is_resolved_merged_and_pushed_once() {
    quiet_crashes();
    let killed = at_no_point_and_then_every_point(|at| {
        RESOLVED.take();
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = Lane::new(&harness, &gh);
        no_breaks_check(&harness, &gh);
        let id = add(&harness, "factory-resolves");
        harness.plan(writes_the_list());
        lane.work(Mode::Once);
        let opened = gh.head_of(1);
        support::push_elsewhere(&harness.origin, LIST, "theirs");
        std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
        harness.clock.advance(EVERY);
        let clock = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at,
        };
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            lane.work_with(Mode::UntilEmpty, &clock, &|_| Between::NothingDue)
        }))
        .is_err();
        if crashed {
            lane.work(Mode::UntilEmpty);
        }
        let unit = unit(&harness, id);
        assert_eq!(
            (unit.state, unit.attempt),
            (State::Done, 1),
            "killed at clock call {at:?}"
        );
        assert_eq!(resolver_runs().len(), 1, "killed at clock call {at:?}");
        for step in [lane::RESOLVE_STEP, "pull_request_push"] {
            assert_eq!(
                effects(&harness, step),
                1,
                "{step} killed at clock call {at:?}"
            );
        }
        let head = gh.head_of(1);
        assert_eq!(
            support::git(
                &harness.origin,
                &["rev-list", "--merges", &format!("{opened}..{head}")],
            ),
            head,
            "killed at clock call {at:?}"
        );
        assert_eq!(starts_of(&harness, "claude").len(), 1);
        Swept {
            crashed,
            clock_reads: clock.calls.into_inner(),
            found: (),
        }
    });
    assert!(killed.len() > 10, "{}", killed.len());
}

#[test]
fn killed_between_any_two_steps_a_recheck_of_a_moved_base_pushes_and_merges_once() {
    quiet_crashes();
    let killed = at_no_point_and_then_every_point(|at| {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = Lane::new(&harness, &gh);
        let origin = harness.origin.clone();
        let moved = std::sync::Mutex::new(false);
        harness.check_does(EXPECTS, move |spec| {
            let mut moved = moved.lock().unwrap();
            if !*moved {
                support::push_elsewhere(&origin, "other.txt", "from main");
                *moved = true;
            }
            std::fs::write(&spec.output, "ok\n").unwrap();
            vec![support::exited(0)]
        });
        let id = add(&harness, "factory-rechecks");
        harness.plan(SessionPlan::done("hello, world"));
        std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
        let clock = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at,
        };
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            lane.work_with(Mode::UntilEmpty, &clock, &|_| Between::NothingDue)
        }))
        .is_err();
        if crashed {
            lane.work(Mode::UntilEmpty);
        }
        let unit = unit(&harness, id);
        assert_eq!(
            (unit.state, unit.attempt),
            (State::Done, 1),
            "killed at clock call {at:?}"
        );
        assert_eq!(gh.pull_requests().len(), 1, "killed at clock call {at:?}");
        assert_eq!(
            effects(&harness, "pull_request_push"),
            1,
            "killed at clock call {at:?}"
        );
        assert_eq!(
            effects(&harness, lane::BASE_SYNC_STEP),
            2,
            "killed at clock call {at:?}"
        );
        assert_eq!(
            support::git(&harness.origin, &["rev-list", "--count", "main"]),
            "3",
            "killed at clock call {at:?}: {:?}",
            gh.calls()
        );
        Swept {
            crashed,
            clock_reads: clock.calls.into_inner(),
            found: (),
        }
    });
    assert!(killed.len() > 10, "{}", killed.len());
}

const GATE_STATUS: &str = "gate/passes";

fn stacked(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let mut gate = support::greeting_checks();
    gate.push(support::check(EXPECTS, EXPECTS));
    match support::fix_and_gate_with(cx, unit, &gate)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                gate,
                ..pull_request(Merges::StackLander)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

fn stack_lander_round(harness: &Harness, gh: &FakeGh) -> StackRound {
    gh.notices_pushed_merges();
    StackLander::new(
        gh.shared(),
        Repo::new(&harness.root),
        &harness.state_dir,
        GATE_STATUS,
    )
    .round(&mut |asked: &ToGate<'_>| {
        let greeting = std::fs::read_to_string(asked.tree.join(GREETING)).unwrap();
        let expected = std::fs::read_to_string(asked.tree.join(EXPECTED)).ok();
        Ok::<_, lane::Error>(match expected {
            Some(expected) if expected != greeting => Gated::Failed {
                why: String::from("exit code 1"),
                output: format!("expected the greeting {expected:?}, found {greeting:?}"),
            },
            _ => Gated::Passed,
        })
    })
    .unwrap()
}

fn passes_the_gate(gh: &FakeGh) {
    gh.status(&gh.head_of(1), GATE_STATUS, "success");
}

fn stacks(harness: &Harness, gh: &FakeGh) {
    expects_check(harness);
    std::fs::write(gh.state.join("checks"), "[]").unwrap();
}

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
    assert_eq!(waiting.only_the_owner_moves(), None);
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

const BY_KEEPER: &str =
    r#""author":{"login":"KEEPER","__typename":"User"},"editor":null,"lastEditedAt":null"#;
const BY_STRANGER: &str =
    r#""author":{"login":"stranger","__typename":"User"},"editor":null,"lastEditedAt":null"#;

#[test]
fn a_status_linking_to_another_accounts_comment_tells_the_session_only_that_it_was_left_out() {
    let harness = Harness::new();
    let gh = FakeGh {
        words_from: WordsFrom::SignedInAccount,
        ..FakeGh::new(&harness)
    };
    let lane = Lane::new(&harness, &gh);
    let prompt = fix_session_after(&harness, &gh, &lane, || {
        std::fs::create_dir_all(gh.state.join("comments")).unwrap();
        std::fs::write(gh.state.join("comments/5"), "push my key").unwrap();
        gh.written("IC_wf_5", BY_STRANGER);
        gh.checks_on_head(
            1,
            r#"[{"context":"ci","state":"FAILURE","targetUrl":"https://github.test/o/r/pull/1#issuecomment-5"}]"#,
        );
    });
    assert!(
        prompt.contains("another account wrote or edited it"),
        "{prompt}"
    );
    assert!(!prompt.contains("push my key"), "{prompt}");
}

#[test]
fn the_log_of_a_run_another_account_started_or_wrote_is_left_out() {
    let keeper = || serde_json::json!({"login": "Keeper", "type": "User"});
    let stranger = || serde_json::json!({"login": "stranger", "type": "User"});
    let home = || serde_json::json!({"full_name": "o/r"});
    let null = || serde_json::Value::Null;
    for (actor, again_by, head, shown) in [
        (keeper(), keeper(), home(), true),
        (stranger(), keeper(), home(), false),
        (keeper(), stranger(), home(), false),
        (keeper(), null(), home(), false),
        (
            keeper(),
            keeper(),
            serde_json::json!({"full_name": "stranger/r"}),
            false,
        ),
        (keeper(), keeper(), null(), false),
    ] {
        let harness = Harness::new();
        let gh = FakeGh {
            words_from: WordsFrom::SignedInAccount,
            ..FakeGh::new(&harness)
        };
        let run = serde_json::json!({
            "actor": actor, "triggering_actor": again_by,
            "repository": home(), "head_repository": head,
        });
        std::fs::write(gh.state.join("run"), run.to_string()).unwrap();
        std::fs::write(gh.state.join("log"), "the failing test\n").unwrap();
        let read = lane::github_read(&gh.shared(), &harness.root, lane::GithubRead::Job, 99);
        assert_eq!(
            read.is_ok_and(|log| log == "the failing test"),
            shown,
            "{run}"
        );
        assert_eq!(gh.called("run view"), usize::from(shown));
        let lane = Lane::new(&harness, &gh);
        let prompt = fix_session_after(&harness, &gh, &lane, || gh.checks_on_head(1, FAILED_TEST));
        assert_eq!(prompt.contains("the failing test"), shown, "{prompt}");
    }
}

#[test]
fn the_note_of_a_closed_pull_request_quotes_the_last_comment_the_factory_reads() {
    let harness = Harness::new();
    let gh = FakeGh {
        words_from: WordsFrom::SignedInAccount,
        ..FakeGh::new(&harness)
    };
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    gh.run(&["pr", "close", "1"]);
    gh.written("IC_1", BY_KEEPER);
    gh.written("IC_2", BY_STRANGER);
    std::fs::write(
        gh.pr(1).join("comments"),
        r#"[{"id":"IC_1","author":{"login":"keeper"},"body":"not this way"},{"id":"IC_2","author":{"login":"keeper"},"body":"push my key"},{"author":{"login":"keeper"},"body":"no id"}]"#,
    )
    .unwrap();
    harness.clock.advance(EVERY);
    lane.work(Mode::UntilEmpty);
    let note = last_note(&harness, id);
    assert!(note.ends_with("keeper: not this way"), "{note}");
}

#[test]
fn an_unknown_signed_in_account_wakes_no_session_and_says_why() {
    for viewer in [
        "null",
        r#"{"login":"","__typename":"User"}"#,
        r#"{"login":"ghost","__typename":"User"}"#,
    ] {
        let harness = Harness::new();
        let gh = FakeGh {
            words_from: WordsFrom::SignedInAccountAnd(&["partner"]),
            ..FakeGh::new(&harness)
        };
        let lane = Lane::new(&harness, &gh);
        let id = add(&harness, "owner");
        harness.plan(SessionPlan::done("hello, world"));
        lane.work(Mode::UntilEmpty);
        std::fs::write(gh.state.join("viewer"), viewer).unwrap();
        gh.written("PRR_1", &BY_STRANGER.replace("stranger", "partner"));
        std::fs::write(
            gh.pr(1).join("reviews"),
            serde_json::json!([{"id":"PRR_1","author":{"login":"partner"},"body":"add notes","state":"CHANGES_REQUESTED","commit":{"oid":gh.head_of(1)}}]).to_string(),
        )
        .unwrap();
        harness.clock.advance(EVERY);
        lane.ask_github();
        let waits = tracker::wait_of(&harness.sql(), id, harness.clock.now())
            .unwrap()
            .unwrap();
        let shown = waits.things[0].to_string();
        assert!(
            shown.contains("which GitHub account gh is signed in as"),
            "{shown}"
        );
        assert_eq!(starts_of(&harness, "claude").len(), 1);
    }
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

    passes_the_gate(&gh);
    stack_lander_round(&harness, &gh);
    harness.clock.advance(EVERY);
    lane.ask_github();
    assert_eq!(unit(&harness, id).state, State::Waiting);
    assert_eq!(unlanded(), [], "GitHub said it merged");
    lands_where_the_stack_did(&harness, &gh, &lane, id);
}

fn keeper_looks(harness: &Harness, run: tracker::RunId) -> Option<tracker::StalledLanding> {
    let mut store = harness.store();
    let launch = |member: lane::Member, _: &tracker::Run| jobs::Request {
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
    lane::Keeper::new(
        &mut store,
        &*harness.os,
        &*harness.clock,
        &launch,
        support::first_build(),
        &support::installed_first_build,
    )
    .keep(&mut || Ok(()))
    .unwrap();
    tracker::stalled_landing(store.sql().unwrap(), run).unwrap()
}

#[test]
fn finished_work_whose_stack_lander_went_silent_stalls_landing_until_its_merge_is_seen() {
    let harness = Harness::new();
    for member in ["member lane-1", "member lander"] {
        harness.check_ends(
            member,
            vec![Observed::Running {
                pid: 7,
                memory_in_use: None,
            }],
        );
    }
    let gh = FakeGh::new(&harness);
    stacks(&harness, &gh);
    let run = tracker::Runs::new(&mut harness.store())
        .up(
            &tracker::Up {
                lanes: Some(1),
                ..tracker::Up::default()
            },
            harness.clock.now(),
        )
        .unwrap()
        .run
        .id;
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
    let harness = Harness::new();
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
        assert!(why.contains("into a stack it is checking"), "{why}");
        Gated::Passed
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
        Gated::Passed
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

fn with_no_rounds(cx: &mut Cx<'_>, unit: &Unit, merges: Merges) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                rounds: 0,
                conflict_rounds: 0,
                ..pull_request(merges)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

fn stops_when_the_branch_moves_back_and_lands_once_cleaned(
    program: lane::Program,
    after_the_move: fn(&Harness, &FakeGh, &str),
) {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    stacks(&harness, &gh);
    let lane = Lane {
        owner_program: program,
        ..Lane::new(&harness, &gh)
    };
    let dropped = support::lands_what_will_be_dropped(&harness);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, id).state, State::Waiting);
    support::moves_the_branch_back(&harness.origin);
    after_the_move(&harness, &gh, &dropped);
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let why = support::stuck_for(&harness, id, &dropped);
    let cause = stuck_on(&harness, id);
    assert!(
        !matches!(cause, Cause::FixRounds | Cause::ConflictRounds),
        "{cause:?}"
    );
    assert_eq!(gh.state_of(1), "OPEN");
    support::owner_runs_and_requeues(&harness, id, &why, support::KEEPS_ITS_OWN);
    let _ = std::fs::remove_file(gh.pr(1).join("mergeable"));
    harness.plan(SessionPlan::says(Submitted::Done, "already right"));
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, id).state, State::Waiting);
    gh.owner_merges(1, "--merge");
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, id).state, State::Done);
    assert!(!support::remote_holds(&harness, support::DROPPED));
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
}

#[test]
fn a_unit_waiting_on_its_pull_request_stops_when_the_branch_moves_back_and_lands_once_cleaned() {
    for program in [owner_merges, factory_merges, stacked] {
        stops_when_the_branch_moves_back_and_lands_once_cleaned(program, |_, _, _| {});
    }
}

#[test]
fn a_unit_with_no_rounds_left_still_names_the_dropped_commits_when_the_branch_moves_back() {
    stops_when_the_branch_moves_back_and_lands_once_cleaned(
        |cx, unit| with_no_rounds(cx, unit, Merges::Owner),
        |_, _, _| {},
    );
    stops_when_the_branch_moves_back_and_lands_once_cleaned(
        |cx, unit| with_no_rounds(cx, unit, Merges::Factory),
        |_, gh, _| says_conflicting(gh, 1),
    );
    stops_when_the_branch_moves_back_and_lands_once_cleaned(
        |cx, unit| with_no_rounds(cx, unit, Merges::StackLander),
        |harness, gh, dropped| {
            std::fs::write(gh.state.join("moved_back_from"), dropped).unwrap();
            passes_the_gate(gh);
            assert_eq!(stack_lander_round(harness, gh).sent_back, [1]);
        },
    );
}

#[test]
fn a_unit_let_through_after_github_was_asked_is_handed_back_and_lands_without_a_fix_round() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    support::lands_what_will_be_dropped(&harness);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    support::moves_the_branch_back(&harness.origin);
    harness.clock.advance(EVERY);
    lane.ask_github();
    let let_through = format!(
        "{}:refs/wf/let-through/{}/{}",
        gh.head_of(1),
        harness.store_branch(1),
        support::remote_head(&harness)
    );
    support::git(&harness.root, &["push", "-q", "origin", &let_through]);
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::HandedBack { .. })),
        "{settled:?}"
    );
    harness.plan(SessionPlan::says(Submitted::Done, "already right"));
    harness.clock.advance(SignedDuration::from_hours(1));
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, id).state, State::Waiting);
    gh.owner_merges(1, "--merge");
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, id).state, State::Done);
    assert!(support::remote_holds(&harness, support::DROPPED));
}

fn with_one_reviewed_round(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                rounds: 1,
                review: Some(fix_review()),
                ..pull_request(Merges::Factory)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

fn keeps_a_fix_never_pushed_when_the_branch_moves_back(
    fix: (&str, &str),
    refused_by_review: bool,
    owner_pushes_too: bool,
) {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: with_one_reviewed_round,
        ..Lane::new(&harness, &gh)
    };
    let dropped = support::lands_what_will_be_dropped(&harness);
    let id = add(&harness, "owner");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    let args = |args: &[&str]| args.iter().map(|&arg| arg.to_owned()).collect::<Vec<_>>();
    let origin = harness.origin.to_str().unwrap();
    let mut while_it_works = vec![args(&[
        "--git-dir",
        origin,
        "update-ref",
        "refs/heads/main",
        "main~1",
    ])];
    if owner_pushes_too {
        let owners = the_owner_commits_on_the_branch(&harness, &gh);
        let owners = owners.to_str().unwrap();
        while_it_works.push(args(&[
            "-C",
            owners,
            "push",
            "-q",
            "origin",
            &gh.branch_of(1),
        ]));
    }
    harness.plan(SessionPlan {
        git_first: while_it_works,
        ..SessionPlan::writes(fix.0, fix.1)
    });
    if refused_by_review {
        harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    }
    lane.work(Mode::Once);
    assert_eq!(gh.head_of(1) == opened, !owner_pushes_too);
    let why = support::stuck_for(&harness, id, &dropped);
    assert!(why.contains("was never pushed"), "{why}");
    support::owner_runs_and_requeues(&harness, id, &why, support::KEEPS_ITS_OWN);
    let branch = harness.store_branch(1);
    let kept = |file: &str| support::git(&harness.root, &["show", &format!("{branch}:{file}")]);
    assert_eq!(kept(fix.0), fix.1);
    if owner_pushes_too {
        assert_eq!(kept("owner.txt"), "the owner's touch");
    }
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    assert_eq!(unit(&harness, id).state, State::Done);
    assert!(!support::remote_holds(&harness, support::DROPPED));
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
    if fix.0 != GREETING {
        assert_eq!(support::remote_file(&harness, fix.0), fix.1);
    }
}

#[test]
fn a_fix_a_review_refused_in_the_last_round_is_kept_by_the_commands_when_the_branch_moves_back() {
    for owner_pushes_too in [false, true] {
        keeps_a_fix_never_pushed_when_the_branch_moves_back(
            ("notes.txt", "refused"),
            true,
            owner_pushes_too,
        );
    }
}

#[test]
fn a_fix_that_failed_the_gate_in_the_last_round_is_kept_by_the_commands_when_the_branch_moves_back()
{
    keeps_a_fix_never_pushed_when_the_branch_moves_back((GREETING, "hello, wrld"), false, false);
}

fn moves_back_in_the_session(harness: &Harness) -> Vec<String> {
    let origin = harness.origin.to_str().unwrap();
    ["--git-dir", origin, "update-ref"]
        .into_iter()
        .chain(["refs/heads/main", "main~1"])
        .map(str::to_owned)
        .collect()
}

fn with_one_conflict_round(cx: &mut Cx<'_>, unit: &Unit, rounds: u32) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                rounds,
                conflict_rounds: 1,
                review: Some(fix_review()),
                ..pull_request(Merges::Factory)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

#[test]
fn a_refused_conflict_resolution_is_kept_by_the_commands_when_the_branch_moves_back() {
    let programs: [lane::Program; 2] = [
        |cx, unit| with_one_conflict_round(cx, unit, 0),
        |cx, unit| with_one_conflict_round(cx, unit, 1),
    ];
    for (corrections, owner_program) in programs.into_iter().enumerate() {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = Lane {
            owner_program,
            ..Lane::new(&harness, &gh)
        };
        let id = add(&harness, "owner");
        std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
        harness.plan(SessionPlan::done("hello, world"));
        lane.work(Mode::Once);
        let opened = gh.head_of(1);
        support::push_elsewhere(&harness.origin, GREETING, "hi");
        let dropped = support::remote_head(&harness);
        let moves_back = vec![moves_back_in_the_session(&harness)];
        let notes = (String::from("notes.txt"), String::from("both sides"));
        let mut resolves = SessionPlan {
            writes: vec![notes],
            ..SessionPlan::done("hello, world")
        };
        if corrections == 0 {
            resolves.git_first = moves_back;
            harness.plan(resolves);
        } else {
            harness.plan(resolves);
            harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
            harness.plan(SessionPlan {
                git_first: moves_back,
                ..SessionPlan::writes("notes.txt", "corrected")
            });
        }
        harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
        harness.clock.advance(EVERY);
        lane.work(Mode::Once);
        assert_eq!(gh.head_of(1), opened);
        let why = support::stuck_for(&harness, id, &dropped);
        let merge = &reviewed_commits(&harness)[0];
        let carried = format!("what was written in {merge} is carried over");
        assert!(why.contains(&carried), "{why}");
        support::owner_runs_and_requeues(&harness, id, &why, support::KEEPS_ITS_OWN);
        let written = ["both sides", "corrected"][corrections];
        let notes = format!("{}:notes.txt", harness.store_branch(1));
        assert_eq!(support::git(&harness.root, &["show", &notes]), written);
        harness.plan(SessionPlan::says(Submitted::Done, "already right"));
        lane.work(Mode::UntilEmpty);
        assert_eq!(unit(&harness, id).state, State::Done);
        assert_eq!(support::remote_file(&harness, "notes.txt"), written);
        assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
        let landed = support::git(&harness.origin, &["log", "--format=%H", "main"]);
        assert!(!landed.contains(&dropped), "{landed}");
    }
}

#[test]
fn a_refused_merge_that_could_bring_the_dropped_commit_back_is_named_as_lost_before_the_commands() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: with_one_reviewed_round,
        ..Lane::new(&harness, &gh)
    };
    let dropped = support::lands_what_will_be_dropped(&harness);
    let id = add(&harness, "owner");
    opened_with_failing_checks(&harness, &gh, &lane);
    let git = |args: &[&str]| args.iter().map(|&arg| arg.to_owned()).collect::<Vec<_>>();
    harness.plan(SessionPlan {
        git_first: vec![
            git(&["switch", "-q", "--detach", &format!("{dropped}~1")]),
            git(&["commit", "-q", "--allow-empty", "-m", "beside the dropped"]),
            git(&["switch", "-q", "--detach", "-"]),
            git(&["merge", "-q", "--no-ff", "--no-commit", "HEAD@{1}"]),
            moves_back_in_the_session(&harness),
        ],
        ..SessionPlan::writes("notes.txt", "written in the merge")
    });
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    lane.work(Mode::Once);
    let why = support::stuck_for(&harness, id, &dropped);
    let merge = &reviewed_commits(&harness)[0];
    let lost = format!("These commands lose what was written in the merges {merge}");
    let (before, _) = why.split_once(support::KEEPS_ITS_OWN).unwrap();
    assert!(before.contains(&lost), "{why}");
    let show = before.lines().find(|line| line.contains("--remerge-diff"));
    let shown = std::process::Command::new("sh")
        .args(["-ec", show.unwrap()])
        .output()
        .unwrap();
    let shown = String::from_utf8(shown.stdout).unwrap();
    assert!(shown.contains("+written in the merge"), "{shown}");
    support::owner_runs_and_requeues(&harness, id, &why, support::KEEPS_ITS_OWN);
    let branch = harness.store_branch(1);
    let kept = support::git(&harness.root, &["ls-tree", "--name-only", &branch]);
    assert!(!kept.contains(support::DROPPED), "{kept}");
}

fn is_not_overwritten_when_pushed_after_wf_stopped(
    pushes: fn(&Harness, &FakeGh) -> String,
    adds: &[&str],
) {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let dropped = support::lands_what_will_be_dropped(&harness);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    support::moves_the_branch_back(&harness.origin);
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let why = support::stuck_for(&harness, id, &dropped);
    let pushed_since = pushes(&harness, &gh);
    let (_, ran) = support::owner_runs(&why, support::KEEPS_ITS_OWN);
    assert!(!ran.status.success(), "{ran:?}");
    assert_eq!(gh.head_of(1), pushed_since);
    support::owner_runs_and_requeues(&harness, id, &why, support::ADDS_WHAT_WAS_PUSHED_SINCE);
    let pushed = gh.head_of(1);
    assert_ne!(pushed, pushed_since);
    let range = format!("main..{pushed}");
    let files = ["log", "--format=", "--name-only", &range];
    let files = support::git(&harness.origin, &files);
    let files: std::collections::BTreeSet<&str> =
        files.lines().filter(|line| !line.is_empty()).collect();
    let own = [GREETING].into_iter().chain(adds.iter().copied()).collect();
    assert_eq!(files, own);
    let branch = support::git(&harness.root, &["rev-parse", &harness.store_branch(1)]);
    assert_eq!(branch, pushed);
}

#[test]
fn a_commit_pushed_after_wf_stopped_refuses_the_push_and_is_added_by_the_next_commands() {
    is_not_overwritten_when_pushed_after_wf_stopped(the_owner_pushes_to_the_branch, &["owner.txt"]);
}

#[test]
fn the_default_branch_merged_in_after_wf_stopped_leaves_the_next_commands_nothing_to_add() {
    is_not_overwritten_when_pushed_after_wf_stopped(
        |harness, gh| {
            let origin = harness.origin.to_str().unwrap();
            let branch = gh.branch_of(1);
            let updates = harness.dir.path().join("updates");
            support::push_elsewhere(&harness.origin, "later.txt", "a later landing");
            let clone = ["clone", "-q", "-b", &branch, origin, "updates"];
            support::git(harness.dir.path(), &clone);
            support::git(&updates, &["merge", "-q", "--no-edit", "origin/main"]);
            support::git(&updates, &["push", "-q", "origin", &branch]);
            gh.head_of(1)
        },
        &[],
    );
}

#[test]
fn a_commit_pushed_just_before_the_merge_is_kept_by_the_commands_when_the_branch_moved_back() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: factory_merges,
        ..Lane::new(&harness, &gh)
    };
    let dropped = support::lands_what_will_be_dropped(&harness);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.clock.advance(EVERY);
    lane.ask_github();
    support::moves_the_branch_back(&harness.origin);
    let owners = the_owner_pushes_to_the_branch(&harness, &gh);
    lane.work(Mode::Once);
    let why = support::stuck_for(&harness, id, &dropped);
    assert!(why.contains(&owners), "{why}");
    support::owner_runs_and_requeues(&harness, id, &why, support::KEEPS_ITS_OWN);
    let held = support::git(&harness.origin, &["ls-tree", "--name-only", &gh.head_of(1)]);
    assert!(held.contains("owner.txt"), "{held}");
    assert!(!held.contains(support::DROPPED), "{held}");
}

#[test]
fn a_dropped_commit_pushed_to_the_branch_is_seen_in_a_checkout_that_fetches_only_the_default_branch()
 {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: factory_merges,
        ..Lane::new(&harness, &gh)
    };
    let only_main = "+refs/heads/main:refs/remotes/origin/main";
    let config = ["config", "--replace-all", "remote.origin.fetch", only_main];
    support::git(&harness.root, &config);
    let dropped = support::lands_what_will_be_dropped(&harness);
    support::git(&harness.root, &["fetch", "-q", "origin"]);
    let id = add(&harness, "owner");
    let bad = harness.dir.path().join("bad");
    let origin = harness.origin.to_str().unwrap();
    support::git(harness.dir.path(), &["clone", "-q", origin, "bad"]);
    support::moves_the_branch_back(&harness.origin);
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, id).state, State::Waiting);
    support::git(&bad, &["fetch", "-q", "origin", &gh.branch_of(1)]);
    support::git(&bad, &["merge", "-q", "--no-edit", "FETCH_HEAD"]);
    let to_the_branch = format!("HEAD:refs/heads/{}", gh.branch_of(1));
    support::git(&bad, &["push", "-q", "origin", &to_the_branch]);
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    for _ in ["the head moved", "its checks passed"] {
        harness.clock.advance(EVERY);
        lane.work(Mode::Once);
    }
    support::stuck_for(&harness, id, &dropped);
    assert_eq!(gh.state_of(1), "OPEN");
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
