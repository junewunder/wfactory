#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU32;

use crate::support;
use crate::support::fake_gh::FakeGh;
use crate::support::{GREETING, Harness, SessionPlan, ask, fix_and_gate, greeting_checks};
use jiff::SignedDuration;
use jobs::JobId;
use lane::{
    BaseMoved, Between, Clock, Cx, Gated, MergeMethod, MergedFiles, Merges, Mode, Outcome,
    Programs, PullRequest, Repo, Resolver, ReviewAsk, Settled, StackLander, StackRound, Stop,
    Submitted, ToGate,
};
use machines::unit::State;
use store::Store;
use tracker::{Cause, Probe, Probes, Tracker, Unit, UnitId};

pub const EVERY: SignedDuration = SignedDuration::from_mins(2);
pub const FAILED_TEST: &str = r#"[{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":"https://github.test/o/r/actions/runs/7/job/99"}]"#;
pub const PASSED_TEST: &str =
    r#"[{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"SUCCESS"}]"#;

pub fn pull_request(merges: Merges) -> PullRequest {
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
        remarks_send_it_back: false,
    }
}

pub const EXPECTS: &str = "expects";
pub const RECHECKS: u32 = 2;

pub fn factory_rechecks_a_moved_base(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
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

pub const CONFLICT_ROUNDS: u32 = 4;

pub fn lands_by_pull_request(
    cx: &mut Cx<'_>,
    unit: &Unit,
    merges: Merges,
) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => {
            cx.land_by_pull_request(&workspace, checked, &pull_request(merges))
        }
        Err(outcome) => Ok(outcome),
    }
}

pub const NO_BREAKS: &str = "no-breaks";
pub const BREAKS: &str = "breaks.txt";

pub fn factory_merges_gated_for_breaks(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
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

pub const SUITE: &str = "suite";

pub fn suite_gate() -> Vec<lane::Check> {
    let mut gate = greeting_checks();
    gate.push(lane::Check::Run(lane::RunCheck {
        red_at_base: Some(lane::WhenRedAtBase::NoNewFailures(
            lane::FailureNames::new(r"^test (\S+) \.\.\. FAILED$").unwrap(),
        )),
        ..support::run_check(SUITE, SUITE)
    }));
    gate
}

pub fn gated_by_a_suite_that_takes_no_red_base(
    cx: &mut Cx<'_>,
    unit: &Unit,
) -> Result<Outcome, Stop> {
    ends_with_the_verdict_of(cx, unit, &[support::check(SUITE, SUITE)])
}

pub fn gated_by_a_suite_compared_by_exit(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let by_exit = lane::Check::Run(lane::RunCheck {
        red_at_base: Some(lane::WhenRedAtBase::SameExit),
        ..support::run_check(SUITE, SUITE)
    });
    ends_with_the_verdict_of(cx, unit, &[by_exit])
}

pub fn ends_with_the_verdict_of(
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

pub fn gated_by_a_suite_red_at_the_base(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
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

pub fn gated(harness: &Harness, check: &str) -> Vec<String> {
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

pub fn owner_merges(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    lands_by_pull_request(cx, unit, Merges::Project)
}

pub fn factory_merges(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    lands_by_pull_request(cx, unit, Merges::Factory)
}

pub fn add(harness: &Harness, kind: &str) -> UnitId {
    Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Make the greeting say hello, world.",
            kind,
            harness.clock.now(),
        )
        .unwrap()
}

pub fn gh_for(gh: &FakeGh, repo: &Repo) -> lane::Gh {
    lane::Gh {
        project: repo.fork.as_ref().map(|_| repo.remote.clone()),
        ..gh.shared()
    }
}

pub struct Lane<'h> {
    pub harness: &'h Harness,
    pub gh: &'h FakeGh,
    pub probes: Vec<Probe>,
    pub queue_cap: Option<u32>,
    pub usage_file: Option<PathBuf>,
    pub build: os::Build,
    pub owner_program: lane::Program,
    pub prepare: Option<lane::Prepare>,
    pub resolvers: Vec<Resolver>,
    pub path: Option<PathBuf>,
    pub repo: Repo,
}

impl<'h> Lane<'h> {
    pub fn new(harness: &'h Harness, gh: &'h FakeGh) -> Lane<'h> {
        Lane::on(harness, gh, Repo::new(&harness.root))
    }

    pub fn on(harness: &'h Harness, gh: &'h FakeGh, repo: Repo) -> Lane<'h> {
        Lane {
            harness,
            gh,
            probes: lane::pull_request_probes(&gh_for(gh, &repo), &repo, EVERY),
            repo,
            queue_cap: None,
            usage_file: None,
            build: support::first_build(),
            owner_program: owner_merges,
            prepare: None,
            resolvers: Vec::new(),
            path: None,
        }
    }

    pub fn ask_github(&self) {
        let clock = self.harness.clock.clone();
        Probes::new(&mut self.harness.store())
            .run_due(&self.probes, &|| clock.now())
            .unwrap();
    }

    pub fn work(&self, mode: Mode) -> Vec<Settled> {
        self.work_with(mode, self.harness.clock.as_ref(), &|_| Between::NothingDue)
            .unwrap()
    }

    pub fn work_with(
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
        setup.settings.gh = gh_for(self.gh, &self.repo);
        setup.repo = self.repo.clone();
        setup.settings.probes = self.probes.iter().map(|probe| probe.name.clone()).collect();
        setup.settings.poll = EVERY;
        setup.settings.usage_file = self.usage_file.clone();
        if let Some(cap) = self.queue_cap {
            setup.settings.queue_cap = cap;
        }
        setup.settings.build = self.build.clone().into();
        setup.settings.resolvers = self.resolvers.clone();
        setup.prepare = self.prepare;
        if let Some(path) = &self.path {
            setup
                .passed_env
                .insert(String::from("PATH"), path.display().to_string());
        }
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

pub fn unit(harness: &Harness, id: UnitId) -> Unit {
    Tracker::new(&mut harness.store()).show(id).unwrap().0
}

pub fn no_breaks_check(harness: &Harness, gh: &FakeGh) {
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

pub fn effects(harness: &Harness, kind: &str) -> i64 {
    harness
        .sql()
        .query_row(
            "SELECT count(*) FROM effect WHERE kind = ?1",
            [kind],
            |row| row.get(0),
        )
        .unwrap()
}

pub const REFUSAL: &str = "notes.txt drops the reason the greeting changed";

pub fn factory_lands_with(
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

pub fn fix_review() -> ReviewAsk {
    ReviewAsk {
        prompt: String::from("Review the fix against its unit."),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(10),
        worker: None,
        asks_what_else: false,
        another_approach: None,
    }
}

pub fn factory_reviews_fixes(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    factory_lands_with(cx, unit, Some(fix_review()))
}

pub const POSTS_STATUS: &str = "posts-status";

pub fn posts_after_the_review(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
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

pub fn posts_in_its_gate_and_reviews_no_fix(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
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

pub fn records_pushed_heads(harness: &Harness, gh: &FakeGh) -> PathBuf {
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

pub fn heads_in(pushed: &Path) -> Vec<String> {
    std::fs::read_to_string(pushed)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

pub fn reviewed_commits(harness: &Harness) -> Vec<String> {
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

pub fn opened_with_failing_checks(harness: &Harness, gh: &FakeGh, lane: &Lane<'_>) -> String {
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

pub const LIST: &str = "list.txt";

thread_local! {
    pub static RESOLVED: std::cell::RefCell<Vec<Vec<String>>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub fn resolver_runs() -> Vec<Vec<String>> {
    RESOLVED.with_borrow(Clone::clone)
}

pub fn stages(dir: &Path, files: &[String], content: &str) -> Result<(), String> {
    for file in files {
        std::fs::write(dir.join(file), content).map_err(|error| error.to_string())?;
        support::git(dir, &["add", "--", file]);
    }
    Ok(())
}

pub fn settles(dir: &Path, files: &[String]) -> Result<(), String> {
    RESOLVED.with_borrow_mut(|runs| runs.push(files.to_vec()));
    stages(dir, &[String::from("stray.txt")], "not asked for")?;
    stages(dir, files, "settled")
}

pub fn stages_the_markers(dir: &Path, files: &[String]) -> Result<(), String> {
    for file in files {
        support::git(dir, &["add", "--", file]);
    }
    Ok(())
}

pub fn leaves_it_unmerged(dir: &Path, files: &[String]) -> Result<(), String> {
    for file in files {
        std::fs::write(dir.join(file), "half done").map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub fn gives_up(dir: &Path, files: &[String]) -> Result<(), String> {
    stages(dir, files, "half done")?;
    Err(String::from("cannot settle it"))
}

pub fn aborts_the_merge(dir: &Path, _: &[String]) -> Result<(), String> {
    support::git(dir, &["merge", "--abort"]);
    Ok(())
}

pub fn lands_with_resolvers(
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

pub fn factory_resolves(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    lands_with_resolvers(cx, unit, vec![Resolver::new("list", [LIST], settles)?])
}

pub fn keeps_it_deleted(dir: &Path, files: &[String]) -> Result<(), String> {
    for file in files {
        support::git(dir, &["rm", "-q", "-f", "--", file]);
    }
    Ok(())
}

pub fn factory_that_keeps_the_list_deleted(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let deletes = Resolver::new("deleted", [LIST], keeps_it_deleted)?;
    lands_with_resolvers(cx, unit, vec![deletes])
}

pub fn factory_with_resolvers_that_fall_short(
    cx: &mut Cx<'_>,
    unit: &Unit,
) -> Result<Outcome, Stop> {
    let resolvers = vec![
        Resolver::new("markers", ["*.txt"], stages_the_markers)?,
        Resolver::new("unmerged", ["*.txt"], leaves_it_unmerged)?,
        Resolver::new("gives-up", ["*.txt"], gives_up)?,
        Resolver::new("aborts", ["*.txt"], aborts_the_merge)?,
    ];
    lands_with_resolvers(cx, unit, resolvers)
}

pub fn writes_the_list() -> SessionPlan {
    SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes(LIST, "ours")
    }
}

pub const EXPECTED: &str = "expected.txt";

pub fn expects_check(harness: &Harness) {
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

pub fn stuck_on(harness: &Harness, id: UnitId) -> Cause {
    let stuck = tracker::stuck_units(harness.store().sql().unwrap()).unwrap();
    stuck
        .into_iter()
        .find(|stuck| stuck.unit == id)
        .unwrap()
        .cause
}

pub fn named(cause: &str) -> Cause {
    Cause::Named(cause.to_owned())
}

pub fn waits_on(harness: &Harness, id: UnitId) -> Vec<String> {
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

pub fn answers_of_the_wait(harness: &Harness, id: UnitId) -> String {
    let waiting = tracker::wait_of(&harness.sql(), id, harness.clock.now());
    waiting.unwrap().unwrap().things[0].to_string()
}

pub fn on_pull_request(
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

pub fn landed_files(settled: &[Settled]) -> Option<MergedFiles> {
    match &settled.last().unwrap().ended {
        Ok(Outcome::Landed(landed)) => landed.merged_files(),
        other => panic!("{other:?}"),
    }
}

pub fn the_owner_commits_on_the_branch(harness: &Harness, gh: &FakeGh) -> PathBuf {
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

pub fn the_owner_pushes_to_the_branch(harness: &Harness, gh: &FakeGh) -> String {
    let owners = the_owner_commits_on_the_branch(harness, gh);
    support::git(&owners, &["push", "-q", "origin", &gh.branch_of(1)]);
    gh.head_of(1)
}

pub const RATE_LIMITED: &str = "GraphQL: API rate limit already exceeded for user ID 1.";

pub fn landed_alone(harness: &Harness, gh: &FakeGh, id: UnitId, settled: &[Settled]) {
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

pub fn says_conflicting(gh: &FakeGh, number: u64) {
    std::fs::write(gh.pr(number).join("mergeable"), "CONFLICTING").unwrap();
}

pub const FAILED_WITHOUT_FAULT: &str = "pull_request.gate_failed_without_fault";

pub const CHANGED_NOTHING: &str = "pull_request.fix_changed_nothing";

pub fn fails_first_beside(
    harness: &Harness,
    gh: &FakeGh,
    check: &str,
    file: &'static str,
    runs: u32,
) {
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

pub fn tells_apart(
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

pub fn leaves_it_be() -> SessionPlan {
    SessionPlan::says(Submitted::Done, "the machine was busy, the work is right")
}

pub fn holds_the_base(harness: &Harness, head: &str) {
    support::git(
        &harness.origin,
        &["merge-base", "--is-ancestor", "main", head],
    );
}

pub fn merges_called(gh: &FakeGh) -> Vec<String> {
    gh.calls()
        .into_iter()
        .filter(|call| call.starts_with("pr merge"))
        .collect()
}

pub fn gated_by_chance_and_reviewed(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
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

pub fn steps(harness: &Harness) -> Vec<String> {
    harness
        .sql()
        .prepare("SELECT kind FROM effect ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

pub const GATE_STATUS: &str = "gate/passes";

pub fn stacked(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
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

pub fn stack_lander_round(harness: &Harness, gh: &FakeGh) -> StackRound {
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
                failed_tests: Vec::new(),
            },
            _ => Gated::Passed { job: JobId(1) },
        })
    })
    .unwrap()
}

pub fn passes_the_gate(gh: &FakeGh) {
    gh.status(&gh.head_of(1), GATE_STATUS, "success");
}

pub fn stacks(harness: &Harness, gh: &FakeGh) {
    expects_check(harness);
    std::fs::write(gh.state.join("checks"), "[]").unwrap();
}
