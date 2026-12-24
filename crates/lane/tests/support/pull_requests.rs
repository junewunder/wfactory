#![allow(dead_code)]

use std::path::{Path, PathBuf};

use crate::support;
use crate::support::fake_gh::FakeGh;
use crate::support::{Harness, SessionPlan, ask, fix_and_gate, greeting_checks};
use jiff::SignedDuration;
use lane::{
    BaseMoved, Between, Clock, Cx, MergeMethod, Merges, Mode, Outcome, Programs, PullRequest, Repo,
    Resolver, ReviewAsk, Settled, Stop,
};
use store::Store;
use tracker::{Probe, Probes, Tracker, Unit, UnitId};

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
    lands_by_pull_request(cx, unit, Merges::Owner)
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

pub struct Lane<'h> {
    pub harness: &'h Harness,
    pub gh: &'h FakeGh,
    pub probes: Vec<Probe>,
    pub queue_cap: Option<u32>,
    pub usage_file: Option<PathBuf>,
    pub build: os::Build,
    pub owner_program: lane::Program,
    pub prepare: Option<lane::Prepare>,
}

impl<'h> Lane<'h> {
    pub fn new(harness: &'h Harness, gh: &'h FakeGh) -> Lane<'h> {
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
