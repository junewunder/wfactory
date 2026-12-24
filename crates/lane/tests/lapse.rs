#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::fs::File;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use jiff::SignedDuration;
use lane::{Cx, Handing, Outcome, Resolver, ReviewAsk, Said, Settle, Stop, Verdict, WorkerChoice};
use machines::Machine;
use os::Observed;
use support::{
    Capture, GREETING, Harness, SessionPlan, ask, captured_by, check, exited, fix_and_check,
    fix_and_gate,
};
use tracker::Unit;

type Held = Arc<Mutex<Option<File>>>;

const STRAY: &str = "stray.txt";

fn lock_the_trees(state_dir: &std::path::Path) -> File {
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state_dir.join(lane::TREES_LOCK))
        .unwrap();
    lock.lock().unwrap();
    lock
}

fn tree(harness: &Harness) -> PathBuf {
    lane::work_tree(&harness.state_dir, tracker::UnitId(1), 1)
}

fn lock_once_started(harness: &Harness, starts: usize) -> Held {
    let held: Held = Arc::new(Mutex::new(None));
    let os = harness.os.clone();
    let holding = held.clone();
    let state_dir = harness.state_dir.clone();
    harness.clock.on_sleep(move |_| {
        let mut held = holding.lock().unwrap();
        if held.is_none() && os.starts().len() >= starts {
            *held = Some(lock_the_trees(&state_dir));
        }
    });
    held
}

fn every_job_ended(harness: &Harness, held: &Held) -> bool {
    let mut store = harness.store();
    let listed = jobs::Jobs::new(&mut store, &*harness.os)
        .list(None)
        .unwrap();
    held.lock().unwrap().is_some()
        && !listed.is_empty()
        && listed.iter().all(|job| job.state.is_final())
}

fn lapse_while_blocked<T: Send>(
    harness: &Harness,
    held: &Held,
    blocked: impl Fn() -> bool,
    step: impl FnOnce() -> T + Send,
) -> T {
    std::thread::scope(|scope| {
        let running = scope.spawn(step);
        let mut polls = 0;
        while !blocked() {
            polls += 1;
            assert!(polls < 3000, "the step never reached the trees lock");
            assert!(
                !running.is_finished(),
                "the step ended before it reached the trees lock"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        harness.clock.advance(SignedDuration::from_mins(31));
        assert_eq!(harness.expire().len(), 1);
        held.lock().unwrap().take();
        running.join().unwrap()
    })
}

fn run_and_lapse_once_jobs_end(
    harness: &Harness,
    starts: usize,
    program: lane::Program,
    claim: &tracker::Claim,
) -> lane::Settled {
    let held = lock_once_started(harness, starts);
    lapse_while_blocked(
        harness,
        &held,
        || every_job_ended(harness, &held),
        || {
            let mut store = harness.store();
            lane::run(
                &mut harness.setup(&mut store, &harness.worker),
                program,
                claim,
            )
        },
    )
}

fn stray_check(spec: &os::JobSpec) -> Vec<Observed> {
    std::fs::write(spec.dir.join(STRAY), "left by the check").unwrap();
    std::fs::write(&spec.output, "suite ok\n").unwrap();
    vec![
        Observed::Running {
            pid: 8,
            memory_in_use: None,
        },
        exited(0),
    ]
}

fn fix_then_run_suite(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask(&unit.body))? else {
        panic!("the session was planned to be done");
    };
    Ok(
        match cx.check(&workspace, &candidate, &[check("suite", "suite")])? {
            Verdict::Pass(checked) => Outcome::HandedBack {
                why: format!("checked {}", checked.commit()),
            },
            other => Outcome::Cant {
                why: format!("{other:?}"),
            },
        },
    )
}

fn review_ask() -> ReviewAsk {
    ReviewAsk {
        prompt: String::from("Review the greeting change."),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(10),
        worker: Some(WorkerChoice::model("opus")),
        asks_what_else: false,
        another_approach: None,
    }
}

fn fix_then_review(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask(&unit.body))? else {
        panic!("the session was planned to be done");
    };
    let reviewed = cx.review(&workspace, &candidate, &review_ask())?;
    Ok(Outcome::Cant {
        why: format!("{reviewed:?}"),
    })
}

fn head(harness: &Harness) -> String {
    support::git(&tree(harness), &["rev-parse", "HEAD"])
}

#[test]
fn a_session_whose_lease_lapses_after_it_submits_stops_before_it_commits_in_its_tree() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan {
        then: vec![
            Observed::Running {
                pid: 7,
                memory_in_use: None,
            },
            exited(0),
        ],
        ..SessionPlan::done("hello, world")
    });
    let base = support::git(&harness.root, &["rev-parse", "HEAD"]);
    let settled = run_and_lapse_once_jobs_end(&harness, 1, fix_and_check, &claim);
    assert!(matches!(settled.ended, Err(Stop::ClaimLost)), "{settled:?}");
    assert_eq!(settled.settle, Settle::Nothing);
    assert_eq!(head(&harness), base);
    assert!(
        !support::git(&tree(&harness), &["status", "--porcelain"]).is_empty(),
        "the session's edit is left for tidy to keep"
    );
    let mut store = harness.store();
    let tidied = lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
    assert_eq!(tidied.removed, vec![tree(&harness)]);
    let kept = support::git(
        &harness.root,
        &["show", &format!("{}:{GREETING}", harness.branch(1))],
    );
    assert_eq!(kept, "hello, world");
}

#[test]
fn a_check_whose_lease_lapses_while_it_runs_stops_before_it_restores_its_tree() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    harness.check_does("suite", stray_check);
    let settled = run_and_lapse_once_jobs_end(&harness, 2, fix_then_run_suite, &claim);
    assert!(matches!(settled.ended, Err(Stop::ClaimLost)), "{settled:?}");
    assert!(
        tree(&harness).join(STRAY).exists(),
        "the check's leftovers are not restored away once the claim has ended"
    );
}

#[test]
fn a_review_whose_lease_lapses_while_it_runs_stops_before_it_restores_its_tree() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan {
        writes: vec![(STRAY.to_owned(), String::from("left by the reviewer"))],
        submits: vec![(lane::Submitted::Pass, String::from("looks right"))],
        then: vec![
            Observed::Running {
                pid: 9,
                memory_in_use: None,
            },
            exited(0),
        ],
        ..SessionPlan::default()
    });
    let settled = run_and_lapse_once_jobs_end(&harness, 2, fix_then_review, &claim);
    assert!(matches!(settled.ended, Err(Stop::ClaimLost)), "{settled:?}");
    assert!(
        tree(&harness).join(STRAY).exists(),
        "the reviewer's change is not restored away once the claim has ended"
    );
}

#[test]
fn a_resumed_landing_whose_lease_lapses_stops_before_it_resets_its_tree() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let away = harness.origin.with_extension("away");
    {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let (workspace, checked) = fix_and_gate(&mut cx, &claim.unit).unwrap().unwrap();
        std::fs::rename(&harness.origin, &away).unwrap();
        let fetch_failed = cx.land(&workspace, checked, &[]);
        assert!(
            matches!(fetch_failed, Err(Stop::Broken(_))),
            "{fetch_failed:?}"
        );
    }
    std::fs::rename(&away, &harness.origin).unwrap();
    std::fs::write(tree(&harness).join(GREETING), "half rebased").unwrap();
    let held: Held = Arc::new(Mutex::new(Some(lock_the_trees(&harness.state_dir))));
    let capture = Capture::default();
    let resumed_the_rebase = || {
        capture
            .named("step.started")
            .iter()
            .any(|step| step["kind"] == "rebase" && step["resuming"] == "true")
    };
    let landed = lapse_while_blocked(&harness, &held, resumed_the_rebase, || {
        captured_by(&capture, || {
            let mut store = harness.store();
            let mut setup = harness.setup(&mut store, &harness.worker);
            let mut cx = Cx::new(&mut setup, &claim);
            let (workspace, checked) = fix_and_gate(&mut cx, &claim.unit)?.unwrap();
            cx.land(&workspace, checked, &[])
        })
    });
    assert!(matches!(landed, Err(Stop::ClaimLost)), "{landed:?}");
    assert_eq!(
        std::fs::read_to_string(tree(&harness).join(GREETING)).unwrap(),
        "half rebased",
        "the reset waits for the lock and finds the claim ended"
    );
}

#[test]
fn an_owners_session_whose_claim_ends_after_it_submits_has_no_file_numbered_in_its_tree() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let taken = harness.owners_session();
    let held: Held = Arc::new(Mutex::new(None));
    let holding = held.clone();
    let handover = taken.handover.clone();
    let state_dir = harness.state_dir.clone();
    let db = harness.db.clone();
    harness.clock.on_sleep(move |now| {
        let mut held = holding.lock().unwrap();
        let Handing::Prompt(prompted) = handover.now() else {
            return;
        };
        if held.is_some() {
            return;
        }
        let notes = prompted.workspace.join("notes");
        std::fs::create_dir(&notes).unwrap();
        std::fs::write(notes.join("0002-ours.txt"), "ours").unwrap();
        support::git(&prompted.workspace, &["add", "-A"]);
        support::git(&prompted.workspace, &["commit", "-q", "-m", "ours"]);
        *held = Some(lock_the_trees(&state_dir));
        lane::submit(
            &mut store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap(),
            prompted.unit.id,
            prompted.attempt,
            prompted.effect,
            lane::Submitted::Done,
            "the note is written",
            now,
        )
        .unwrap();
    });
    let submitted = || matches!(taken.handover.now(), Handing::Running { .. });
    let settled = lapse_while_blocked(&harness, &held, submitted, || {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.taken_by = Some(taken.clone());
        setup.settings.resolvers = vec![Resolver::numbers("notes", "notes")];
        lane::run(&mut setup, fix_and_check, &claim)
    });
    assert!(matches!(settled.ended, Err(Stop::ClaimLost)), "{settled:?}");
    assert_eq!(
        support::git(&tree(&harness), &["ls-files", "notes"]),
        "notes/0002-ours.txt",
        "a lane without the claim commits nothing in the tree"
    );
}
