#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lane::{
    Check, Cx, Error, MAY_CHANGE_CHECK, Outcome, SHARED_SCOPE, Scope, Scopes, Settle, Stop,
    outside_its_scope,
};
use machines::unit::State;
use support::{
    GREETING, Harness, SessionPlan, fix_and_hand_off, fix_and_land, remote_head, run_check,
};
use tracker::{Tracker, Unit};

fn scope_by_title(unit: &Unit) -> String {
    unit.title.clone()
}

fn factory_scopes() -> Scopes {
    Scopes::new(
        vec![
            Scope::shared(["src.rs", "src/**"])
                .unwrap()
                .check(run_check("build", "build")),
            Scope::new("greet", [GREETING])
                .unwrap()
                .check(run_check("greeting", "check-greeting")),
            Scope::new("notes", ["notes.txt", "notes/**"])
                .unwrap()
                .check(run_check("notes", "check-notes"))
                .check(run_check("spelling", "check-spelling")),
        ],
        scope_by_title,
    )
    .unwrap()
}

fn refused(scopes: Vec<Scope>) -> Error {
    Scopes::new(scopes, scope_by_title).unwrap_err()
}

fn names(checks: &[Check]) -> Vec<&str> {
    checks.iter().map(Check::name).collect()
}

#[test]
fn scopes_with_no_shared_scope_are_refused_naming_scope_shared() {
    let error = refused(vec![Scope::new("greet", [GREETING]).unwrap()]);
    assert!(
        matches!(&error, Error::NoSharedScope { names } if names == "greet"),
        "{error:?}"
    );
    assert!(
        error
            .to_string()
            .contains("add one with .scope(Scope::shared(patterns))"),
        "{error}"
    );
    assert!(matches!(refused(Vec::new()), Error::NoSharedScope { .. }));
}

#[test]
fn a_second_shared_scope_is_refused_and_told_to_merge_into_one() {
    let error = refused(vec![
        Scope::shared(["src/**"]).unwrap(),
        Scope::shared(["lib/**"]).unwrap(),
    ]);
    assert!(matches!(error, Error::SharedScopeTwice), "{error:?}");
    assert!(
        error
            .to_string()
            .contains("put all its patterns and checks in one"),
        "{error}"
    );
}

#[test]
fn two_scopes_of_one_name_are_refused() {
    let error = refused(vec![
        Scope::shared(["src/**"]).unwrap(),
        Scope::new("greet", [GREETING]).unwrap(),
        Scope::new("greet", ["other.txt"]).unwrap(),
    ]);
    assert!(
        matches!(&error, Error::ScopeNamedTwice { name } if name == "greet"),
        "{error:?}"
    );
    assert!(
        error
            .to_string()
            .contains("give each scope a name of its own"),
        "{error}"
    );
}

#[test]
fn a_scope_name_outside_lowercase_digits_underscore_and_dash_is_refused() {
    for name in ["Zelda", "two words", "", "a/b", "é"] {
        let error = refused(vec![
            Scope::shared(["src/**"]).unwrap(),
            Scope::new(name, ["x/**"]).unwrap(),
        ]);
        assert!(
            matches!(&error, Error::BadScopeName { name: refused } if refused == name),
            "{name}: {error:?}"
        );
        assert!(error.to_string().contains("rename it"), "{error}");
    }
    for name in ["zelda", "mii-gunner", "pac_man", "r2"] {
        Scopes::new(
            vec![
                Scope::shared(["src/**"]).unwrap(),
                Scope::new(name, ["x/**"]).unwrap(),
            ],
            scope_by_title,
        )
        .unwrap();
    }
}

#[test]
fn a_unit_scope_lands_with_its_own_checks_and_the_shared_scope_with_everyones() {
    let scopes = factory_scopes();
    assert_eq!(
        names(&scopes.landing_checks("notes").unwrap()),
        ["notes", "spelling"]
    );
    assert_eq!(
        names(&scopes.landing_checks(SHARED_SCOPE).unwrap()),
        ["build", "greeting", "notes", "spelling"]
    );
    let error = scopes.landing_checks("gone").unwrap_err();
    assert!(
        error
            .to_string()
            .contains("its scopes are shared, greet, notes"),
        "{error}"
    );
}

fn claim_in(harness: &Harness, scope: &str) -> tracker::Claim {
    harness.claim(scope)
}

fn scope_gate(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    let gate = cx.scope_gate()?;
    Ok(Outcome::Finished {
        note: names(&gate).join(" "),
    })
}

#[test]
fn the_scope_gate_is_the_scopes_may_change_then_its_checks_and_nothing_without_scopes() {
    let harness = Harness::new();
    let claim = claim_in(&harness, "notes");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.scopes = Some(factory_scopes());
    let settled = lane::run(&mut setup, scope_gate, &claim);
    assert_eq!(
        settled.ended.unwrap(),
        Outcome::Finished {
            note: format!("{MAY_CHANGE_CHECK} notes spelling")
        }
    );
    let claim = claim_in(&harness, "notes");
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        scope_gate,
        &claim,
    );
    assert_eq!(
        settled.ended.unwrap(),
        Outcome::Finished {
            note: String::new()
        }
    );
}

fn steps_of(harness: &Harness, unit: i64) -> Vec<(String, String)> {
    harness
        .sql()
        .prepare("SELECT kind, input FROM effect WHERE unit = ?1 ORDER BY attempt, seq")
        .unwrap()
        .query_map([unit], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn a_candidate_inside_its_scope_is_handed_off_with_its_scope_after_a_check_of_what_changed() {
    let harness = Harness::new();
    let claim = claim_in(&harness, "greet");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.scopes = Some(factory_scopes());
    let settled = lane::run(&mut setup, fix_and_hand_off, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::HandedOff(_))),
        "{settled:?}"
    );
    let candidates = Tracker::new(&mut harness.store())
        .candidates(claim.unit.id)
        .unwrap();
    assert_eq!(candidates[0].scope.as_deref(), Some("greet"));
    let steps = steps_of(&harness, claim.unit.id.0);
    let (kind, input) = steps.last().unwrap();
    assert_eq!(kind, "check");
    let input: serde_json::Value = serde_json::from_str(input).unwrap();
    assert_eq!(input["may_change"], serde_json::json!([GREETING]));
}

#[test]
fn a_factory_with_no_scopes_hands_off_with_the_steps_it_took_before_and_no_scope() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        fix_and_hand_off,
        &claim,
    );
    assert!(
        matches!(settled.ended, Ok(Outcome::HandedOff(_))),
        "{settled:?}"
    );
    let kinds: Vec<String> = steps_of(&harness, claim.unit.id.0)
        .into_iter()
        .map(|(kind, _)| kind)
        .collect();
    assert_eq!(kinds, ["workspace", "session", "check"]);
    let candidates = Tracker::new(&mut harness.store())
        .candidates(claim.unit.id)
        .unwrap();
    assert_eq!(candidates[0].scope, None);
}

#[test]
fn a_candidate_outside_its_scope_is_handed_back_naming_the_files_the_scope_and_the_shared_scope() {
    let harness = Harness::new();
    let before = remote_head(&harness);
    let claim = claim_in(&harness, "greet");
    harness.plan(SessionPlan {
        writes: vec![
            (String::from("notes.txt"), String::from("a note")),
            (String::from("src.rs"), String::from("shared code")),
        ],
        ..SessionPlan::done("hello, world")
    });
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.scopes = Some(factory_scopes());
    let settled = lane::run(&mut setup, fix_and_hand_off, &claim);
    let Err(Stop::OutsideScope { scope, why }) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert_eq!(scope, "greet");
    let greet = Scope::new("greet", [GREETING]).unwrap();
    assert_eq!(why, &outside_its_scope(&greet, &["notes.txt", "src.rs"]));
    assert_eq!(
        why,
        "changed files outside the scope greet: notes.txt, src.rs. The scope greet may change only greeting.txt. A change outside them belongs in a unit of the shared scope: undo it here, and if this unit really needs it, say so with `submit --outcome needs` so the shared change becomes a unit of its own"
    );
    assert_eq!(settled.outcome_name(), "outside_scope");
    assert_eq!(
        settled.settle,
        Settle::Release {
            reason: why.clone()
        }
    );
    assert_eq!(harness.unit(&claim).state, State::Queued);
    assert!(
        Tracker::new(&mut harness.store())
            .candidates(claim.unit.id)
            .unwrap()
            .is_empty()
    );
    assert_eq!(remote_head(&harness), before);
}

#[test]
fn a_shared_unit_outside_the_shared_scope_is_told_no_scope_owns_the_change() {
    let shared = Scope::shared(["src/**"]).unwrap();
    assert!(
        outside_its_scope(&shared, &["README.md"]).ends_with(
            "A change outside them belongs to no scope of this factory: undo it, or if this unit really needs it, say so with `submit --outcome needs` so the owner can widen the shared scope"
        )
    );
}

#[test]
fn a_scope_of_that_names_no_scope_stops_the_unit_and_lists_the_scopes() {
    let harness = Harness::new();
    let claim = claim_in(&harness, "zelda");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.scopes = Some(factory_scopes());
    let settled = lane::run(&mut setup, fix_and_hand_off, &claim);
    let Err(Stop::Broken(Error::UnknownScope { named, names, .. })) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert_eq!(
        (named.as_str(), names.as_str()),
        ("zelda", "shared, greet, notes")
    );
    let Settle::Escalate { reason } = &settled.settle else {
        panic!("{settled:?}");
    };
    assert!(
        reason.contains(
            "scope_of returns one of shared, greet, notes, and the harness never guesses"
        ),
        "{reason}"
    );
    assert_eq!(harness.unit(&claim).state, State::Stuck);
}

#[test]
fn a_claim_in_a_factory_with_scopes_may_not_land_and_is_pointed_to_hand_off() {
    let harness = Harness::new();
    let before = remote_head(&harness);
    let claim = claim_in(&harness, "greet");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.scopes = Some(factory_scopes());
    let settled = lane::run(&mut setup, fix_and_land, &claim);
    let Err(stop @ Stop::Broken(Error::LandsThroughItsScope)) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert!(stop.to_string().contains("call cx.hand_off"), "{stop}");
    assert!(matches!(settled.settle, Settle::Escalate { .. }));
    assert_eq!(remote_head(&harness), before);
}
