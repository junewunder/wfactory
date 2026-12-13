#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lane::{
    Candidate, Check, Clock, Cx, LanderOf, LanderSettled, MayChange, Mode, Outcome, Programs, Said,
    Scope, Scopes, Stop, Submitted, Verdict, Workspace,
};
use machines::unit::State;
use support::{Harness, SessionPlan, ask, captured, exited, git, remote_file, run_check};
use tracker::{NewUnit, On, Stands, Tracker, Unit, UnitId};

const SHARED_CHANGE: &str = "shared-change";
const SHARED_PATTERNS: [&str; 1] = ["src-*"];
const HELPER: &str = "src-helper.txt";
const ZELDA_FILE: &str = "zelda-a.txt";

fn scope_by_kind(unit: &Unit) -> String {
    if unit.kind == SHARED_CHANGE {
        String::from(lane::SHARED_SCOPE)
    } else {
        unit.title.clone()
    }
}

fn factory_scopes() -> Scopes {
    Scopes::new(
        vec![
            Scope::shared(SHARED_PATTERNS)
                .unwrap()
                .check(run_check("build", "build")),
            Scope::new("zelda", ["zelda-*"])
                .unwrap()
                .check(run_check("zelda", "check-zelda")),
            Scope::new("link", ["link-*"])
                .unwrap()
                .check(run_check("link", "check-link")),
        ],
        scope_by_kind,
    )
    .unwrap()
}

fn shared_part(workspace: &Workspace, candidate: &Candidate, gate: &[Check]) -> Vec<String> {
    let Some(Check::MayChange(own)) = gate.first() else {
        return Vec::new();
    };
    let changed = git(
        &workspace.path,
        &[
            "diff",
            "--name-only",
            &format!("{}...{}", workspace.base, candidate.commit()),
        ],
    );
    let changed: Vec<String> = changed.lines().map(String::from).collect();
    let shared = MayChange::new(SHARED_PATTERNS).unwrap();
    let outside: Vec<String> = own
        .outside(&changed)
        .into_iter()
        .map(String::from)
        .collect();
    if outside.iter().all(|path| shared.allows(path)) {
        outside
    } else {
        Vec::new()
    }
}

fn unit_in_its_scope(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let gate = cx.scope_gate()?;
    let mut prompt = unit.body.clone();
    for _ in 0..2 {
        let candidate = match cx.session(&workspace, &ask(&prompt))? {
            Said::Done { candidate, .. } => candidate,
            other => {
                return Ok(Outcome::HandedBack {
                    why: format!("{other:?}"),
                });
            }
        };
        let findings = match cx.check(&workspace, &candidate, &gate)? {
            Verdict::Pass(checked) => {
                return Ok(Outcome::HandedOff(cx.hand_off(&workspace, checked, &[])?));
            }
            Verdict::Fail(findings) => findings,
            other @ Verdict::NoVerdict { .. } => {
                return Ok(Outcome::HandedBack {
                    why: format!("{other:?}"),
                });
            }
        };
        let shared = shared_part(&workspace, &candidate, &gate);
        if shared.is_empty() {
            return Ok(Outcome::HandedBack { why: findings.why });
        }
        let child = cx.add_unit(
            &format!("shared change of {}", candidate.commit()),
            &NewUnit {
                title: "the shared change",
                body: &format!(
                    "Bring {} over from {}.",
                    shared.join(" "),
                    candidate.commit()
                ),
                kind: SHARED_CHANGE,
                ..NewUnit::default()
            },
        )?;
        let woke = cx.wait_for_all([On::Unit(child)])?;
        let Stands::Done {
            landed: Some(commit),
            ..
        } = &woke[0].stands
        else {
            return Ok(Outcome::Needs {
                question: format!("the shared change did not land: {}", woke[0]),
            });
        };
        prompt = format!(
            "{}\n\nThe shared change landed as {commit}: rebase onto it first.",
            unit.body
        );
    }
    Ok(Outcome::HandedBack {
        why: String::from("two sessions and no candidate"),
    })
}

fn change_shared_code(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let gate = cx.scope_gate()?;
    let candidate = match cx.session(&workspace, &ask(&unit.body))? {
        Said::Done { candidate, .. } => candidate,
        other => {
            return Ok(Outcome::HandedBack {
                why: format!("{other:?}"),
            });
        }
    };
    match cx.check(&workspace, &candidate, &gate)? {
        Verdict::Pass(checked) => Ok(Outcome::HandedOff(cx.hand_off(&workspace, checked, &[])?)),
        other => Ok(Outcome::HandedBack {
            why: format!("{other:?}"),
        }),
    }
}

fn programs() -> Programs {
    Programs::new()
        .with("unit", unit_in_its_scope)
        .with(SHARED_CHANGE, change_shared_code)
}

fn work_once(harness: &Harness) -> Vec<lane::Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.scopes = Some(factory_scopes());
    lane::work(&mut setup, &programs(), Mode::Once).unwrap()
}

fn land_once(harness: &Harness, of: &LanderOf) -> Vec<LanderSettled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.scopes = Some(factory_scopes());
    setup.settings.holder = of.holder();
    lane::land_queue(&mut setup, lane::serial, of, Mode::Once).unwrap()
}

fn state(harness: &Harness, id: UnitId) -> State {
    Tracker::new(&mut harness.store()).show(id).unwrap().0.state
}

fn last_candidate(harness: &Harness, id: UnitId) -> tracker::Candidate {
    Tracker::new(&mut harness.store())
        .candidates(id)
        .unwrap()
        .pop()
        .unwrap()
}

fn checks_judged(capture: &support::Capture) -> Vec<String> {
    let mut judged: Vec<String> = capture
        .named("check.ended")
        .into_iter()
        .chain(capture.named("check.reused"))
        .map(|fields| fields["check"].clone())
        .filter(|check| check != lane::MAY_CHANGE_CHECK)
        .collect();
    judged.sort();
    judged
}

#[test]
fn a_unit_files_its_shared_change_as_a_child_waits_for_the_shared_lander_to_land_it_and_lands_through_its_own_scope()
 {
    let harness = Harness::new();
    let zelda_ran_in: Arc<Mutex<Vec<(PathBuf, bool)>>> = Arc::default();
    {
        let zelda_ran_in = zelda_ran_in.clone();
        harness.check_does("check-zelda", move |spec| {
            let helped = spec.dir.join(HELPER).exists();
            zelda_ran_in
                .lock()
                .unwrap()
                .push((spec.dir.clone(), helped));
            vec![exited(if helped { 0 } else { 1 })]
        });
    }
    harness.check_ends("build", vec![exited(0)]);
    harness.check_ends("check-link", vec![exited(0)]);
    let parent = Tracker::new(&mut harness.store())
        .add("zelda", "Write zelda-a.txt.", "unit", harness.clock.now())
        .unwrap();
    harness.plan(SessionPlan {
        writes: vec![
            (String::from(ZELDA_FILE), String::from("zelda")),
            (String::from(HELPER), String::from("help")),
        ],
        ..SessionPlan::writes(ZELDA_FILE, "zelda")
    });
    let settled = work_once(&harness);
    assert_eq!(settled[0].outcome_name(), "suspended", "{settled:?}");
    assert_eq!(state(&harness, parent), State::Waiting);

    harness.plan(SessionPlan::writes(HELPER, "help"));
    let settled = work_once(&harness);
    let child = settled[0].unit;
    assert_eq!(settled[0].outcome_name(), "handed_off", "{settled:?}");
    let candidate = last_candidate(&harness, child);
    assert_eq!(candidate.scope.as_deref(), Some(lane::SHARED_SCOPE));
    assert!(
        land_once(&harness, &LanderOf::UnitScope(String::from("zelda"))).is_empty(),
        "the zelda lander does not take the shared change"
    );

    let (landed, capture) = captured(|| land_once(&harness, &LanderOf::SharedScope));
    assert_eq!(landed.len(), 1, "{landed:?}");
    assert_eq!(landed[0].outcome_name(), "landed");
    assert_eq!(state(&harness, child), State::Done);
    assert_eq!(remote_file(&harness, HELPER), "help");
    assert_eq!(
        checks_judged(&capture),
        ["build", "link", "zelda"],
        "the shared landing judged the change by every scope's checks"
    );

    harness.plan(SessionPlan {
        git_first: vec![
            vec![
                String::from("fetch"),
                String::from("-q"),
                String::from("origin"),
            ],
            vec![
                String::from("rebase"),
                String::from("-q"),
                String::from("origin/main"),
            ],
        ],
        ..SessionPlan::says(Submitted::Done, "rebased onto the shared change")
    });
    let settled = work_once(&harness);
    assert_eq!(settled[0].unit, parent);
    assert_eq!(settled[0].outcome_name(), "handed_off", "{settled:?}");
    let landed_child = last_candidate(&harness, child).landed.unwrap();
    let handed = last_candidate(&harness, parent).commit;
    git(
        &harness.root,
        &["merge-base", "--is-ancestor", &landed_child, &handed],
    );
    assert_eq!(
        git(
            &harness.root,
            &["diff", "--name-only", &format!("{landed_child}..{handed}")]
        ),
        ZELDA_FILE,
        "the parent's candidate stands on the landed shared change and holds only its own file"
    );
    let work = harness.state_dir.join(lane::WORK_DIR);
    let gated: Vec<bool> = zelda_ran_in
        .lock()
        .unwrap()
        .iter()
        .filter(|(dir, _)| dir.starts_with(&work))
        .map(|(_, helped)| *helped)
        .collect();
    assert_eq!(
        gated,
        [true],
        "the parent's gate ran once, in its own tree, which held the landed shared change"
    );

    assert!(
        land_once(&harness, &LanderOf::SharedScope).is_empty(),
        "the shared lander does not take a unit scope's candidate"
    );
    let (landed, capture) =
        captured(|| land_once(&harness, &LanderOf::UnitScope(String::from("zelda"))));
    assert_eq!(landed.len(), 1, "{landed:?}");
    assert_eq!(landed[0].outcome_name(), "landed");
    assert_eq!(state(&harness, parent), State::Done);
    assert_eq!(remote_file(&harness, ZELDA_FILE), "zelda");
    assert_eq!(remote_file(&harness, HELPER), "help");
    assert_eq!(
        checks_judged(&capture),
        ["zelda"],
        "the unit's landing judged it by its own scope's check alone"
    );
}
