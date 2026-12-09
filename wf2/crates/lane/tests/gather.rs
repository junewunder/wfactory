#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::cell::Cell;

use lane::{Check, Cx, GATHER_NAME_RULE, Outcome, Said, Settle, Stop, Verdict};
use machines::unit::State;
use support::{GREETING, Harness, SessionPlan, ask, captured, exited};
use tracker::Unit;

const SEEN: &str = "seen.txt";
const INPUTS: &str = ".wf-gathered/inputs.md";

fn copies_what_it_was_given() -> SessionPlan {
    SessionPlan {
        copies: vec![(INPUTS.to_owned(), SEEN.to_owned())],
        submits: vec![(lane::Submitted::Done, String::from("copied"))],
        then: vec![exited(0)],
        ..SessionPlan::default()
    }
}

fn greeting_as_found(workspace: &lane::Workspace) -> Result<String, std::io::Error> {
    let greeting = std::fs::read_to_string(workspace.path.join(GREETING))?;
    Ok(format!("the greeting reads: {greeting}\n"))
}

#[test]
fn the_session_is_told_the_gathered_path_and_reads_the_gathered_content_there() {
    let harness = Harness::new();
    let claim = harness.claim("copy the inputs");
    harness.plan(copies_what_it_was_given());
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let (gathered, capture) = captured(|| cx.gather(&workspace, "inputs.md", greeting_as_found));
    let gathered = gathered.unwrap();
    assert_eq!(gathered.relative_path().to_str(), Some(INPUTS));
    assert_eq!(gathered.bytes(), "the greeting reads: hello\n".len());
    let logged = capture.named("gather.ended");
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(logged[0]["gathered"], "inputs.md");
    assert_eq!(logged[0]["bytes"], gathered.bytes().to_string());
    assert_eq!(logged[0]["unit"], "1");
    assert_eq!(logged[0]["attempt"], "1");
    assert_eq!(
        support::git(&workspace.path, &["status", "--porcelain"]),
        "",
        "the gathered files leave the work tree clean"
    );
    let mut asked = ask("Copy the inputs to seen.txt.");
    asked.read_first = vec![gathered];
    let Said::Done { candidate, .. } = cx.session(&workspace, &asked).unwrap() else {
        panic!("the session did not finish");
    };
    let prompt = std::fs::read_to_string(
        harness
            .state_dir
            .join(lane::PROMPTS_DIR)
            .join("t1.a1.s2.txt"),
    )
    .unwrap();
    assert!(
        prompt.starts_with(&format!(
            "Copy the inputs to seen.txt.\n\nRead these first: the harness gathered them for this unit before the session started.\n- `{INPUTS}` (26 bytes)\n\n---\n"
        )),
        "{prompt}"
    );
    assert_eq!(
        support::git(
            &harness.root,
            &["show", &format!("{}:{SEEN}", candidate.commit())]
        ),
        "the greeting reads: hello"
    );
    assert_eq!(
        support::git(
            &harness.root,
            &["diff", "--name-only", &workspace.base, candidate.commit()]
        ),
        SEEN,
        "the candidate holds only what the session made, nothing gathered"
    );
    let gate = [Check::may_change([SEEN]).unwrap()];
    assert!(
        matches!(
            cx.check(&workspace, &candidate, &gate).unwrap(),
            Verdict::Pass(_)
        ),
        "may-change does not see the gathered files"
    );
}

#[test]
fn a_replay_returns_the_recorded_content_and_never_gathers_again() {
    let harness = Harness::new();
    let claim = harness.claim("copy the inputs");
    let gathers = Cell::new(0);
    let gather = |workspace: &lane::Workspace| {
        gathers.set(gathers.get() + 1);
        greeting_as_found(workspace)
    };
    let mut store = harness.store();
    let first = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        cx.gather(&workspace, "inputs.md", gather).unwrap()
    };
    let tree = lane::work_tree(&harness.state_dir, claim.unit.id, claim.attempt);
    std::fs::write(tree.join(GREETING), "the source changed").unwrap();
    std::fs::remove_dir_all(tree.join(".wf-gathered")).unwrap();
    let replayed = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        cx.gather(&workspace, "inputs.md", gather).unwrap()
    };
    assert_eq!(gathers.get(), 1);
    assert_eq!(replayed, first);
    assert_eq!(
        std::fs::read_to_string(tree.join(INPUTS)).unwrap(),
        "the greeting reads: hello\n",
        "the replay writes the recorded content back, not the changed source"
    );
}

fn gathers_from_nowhere(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let gathered = cx.gather(&workspace, "inputs.md", |workspace| {
        std::fs::read_to_string(workspace.path.join("reference.json"))
            .map_err(|error| format!("reference.json: {error}"))
    })?;
    let mut asked = ask("never asked");
    asked.read_first = vec![gathered];
    cx.session(&workspace, &asked)?;
    Ok(Outcome::HandedBack {
        why: String::from("unreachable"),
    })
}

#[test]
fn a_failed_gather_stops_the_program_before_any_session_and_the_owner_hears_why() {
    let harness = Harness::new();
    let claim = harness.claim("copy the inputs");
    let mut store = harness.store();
    let (settled, capture) = captured(|| {
        lane::run(
            &mut harness.setup(&mut store, &harness.worker),
            gathers_from_nowhere,
            &claim,
        )
    });
    let Err(Stop::GatherFailed { name, why }) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert_eq!(name, "inputs.md");
    assert!(why.starts_with("reference.json: "), "{why}");
    assert!(
        matches!(&settled.settle, Settle::Escalate { reason } if reason.starts_with("gathering inputs.md failed: reference.json: ")),
        "{:?}",
        settled.settle
    );
    assert_eq!(settled.outcome_name(), "gather_failed");
    assert_eq!(harness.unit(&claim).state, State::Stuck);
    assert!(harness.os.starts().is_empty(), "no session was started");
    assert_eq!(capture.named("gather.failed").len(), 1);
    let recorded: String = harness
        .sql()
        .query_row(
            "SELECT result FROM effect WHERE kind = 'gather'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(recorded.contains(r#""gathered":"failed""#), "{recorded}");
}

#[test]
fn a_name_that_is_not_one_plain_file_name_is_refused_before_any_step() {
    let harness = Harness::new();
    let claim = harness.claim("copy the inputs");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    for name in ["../escape.md", ".gitignore", ""] {
        let refused = cx.gather(&workspace, name, |_| Ok::<_, String>(String::from("x")));
        assert!(
            matches!(&refused, Err(Stop::GatherFailed { why, .. }) if why == GATHER_NAME_RULE),
            "{name}: {refused:?}"
        );
    }
    assert_eq!(support::effects(&harness).len(), 1);
}
