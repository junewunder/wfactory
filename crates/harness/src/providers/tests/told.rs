use std::sync::atomic::{AtomicU32, Ordering};

use goals::{Pick, Scope, Told};
use tracker::{Tracker, UnitId};
use wf::{Outcome, json};

use super::support::{self, exited};
use super::{Factory, GATE, passes, wrote};
use crate::intake::marked;
use crate::tell_owner::tests::call;
use crate::tell_owner::{HEADING, NOTHING_RECORDED, PICKED_HEADING, PICKS_NOT_RECORDED};

fn told_by_the_attempt_that_landed(factory: &Factory) -> Option<Told> {
    let sql = factory.harness.sql();
    let landing = tracker::last_landing(&sql, UnitId(1)).unwrap().unwrap();
    lane::last_observed(&sql, UnitId(1), landing.attempt, goals::TOLD_OWNER)
        .unwrap()
        .expect("each attempt that lands observes what its session told")
}

#[test]
fn the_last_thing_told_stands_directly_below_the_report_and_no_commit_holds_it() {
    let factory = Factory::new(&[], None);
    let unit = Tracker::new(&mut factory.harness.store())
        .show(UnitId(1))
        .unwrap()
        .0;
    let gates = AtomicU32::new(0);
    factory.harness.check_does(GATE, move |spec| {
        if gates.fetch_add(1, Ordering::SeqCst) > 0 {
            return vec![exited(0)];
        }
        for command in ["greet", "greet --loud"] {
            let arguments = json!({"try": command, "shows": "It greets.", "scope": "as_asked", "picked": [{"what": "it says hello", "other_choice": "it waves"}]});
            call(&unit, &spec.dir, &arguments).unwrap();
        }
        call(&unit, &spec.dir, &json!({"try": "refused"})).unwrap_err();
        assert_eq!(support::git(&spec.dir, &["status", "--porcelain"]), "");
        vec![exited(1)]
    });
    factory.session(wrote()).session(wrote()).session(passes());
    let settled = factory.work();
    assert!(
        matches!(settled.last().unwrap().ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    let body = factory.body();
    assert!(
        body.starts_with(&marked(&format!(
            "wrote hello, world\n\n{HEADING}\n\n    greet --loud\n\nShows: It greets.\n\nScope: as asked\n\n{PICKED_HEADING}\n\n- it says hello (the other choice: it waves)\n\n---"
        ), UnitId(1))),
        "{body}"
    );
    assert_eq!(
        told_by_the_attempt_that_landed(&factory),
        Some(Told {
            to_try: String::from("greet --loud"),
            shows: String::from("It greets."),
            scope: Scope::AsAsked,
            picked: Some(vec![Pick {
                what: String::from("it says hello"),
                other_choice: String::from("it waves"),
            }]),
        })
    );
}

#[test]
fn a_session_that_told_nothing_costs_no_round_and_the_body_says_so() {
    let factory = Factory::new(&[], None);
    factory.session(wrote()).session(passes());
    factory.work();
    assert_eq!(factory.asked().len(), 2);
    let body = factory.body();
    assert!(
        body.starts_with(&marked(
            &format!("wrote hello, world\n\n{HEADING}\n\n{NOTHING_RECORDED}\n\n{PICKED_HEADING}\n\n{PICKS_NOT_RECORDED}\n\n---"),
            UnitId(1)
        )),
        "{body}"
    );
    assert_eq!(told_by_the_attempt_that_landed(&factory), None);
}
