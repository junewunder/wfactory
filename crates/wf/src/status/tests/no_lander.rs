use std::fs::{File, TryLockError};
use std::sync::atomic::{AtomicBool, Ordering};

use jiff::tz::TimeZone;
use store::Store;
use test_services::Scripted;
use tracker::{LanderTakes, Runs, Tracker, UnitId};

use super::{Db, Landers, NO_SCOPES, at, ready_to_land, status, up, zelda_and_link};
use crate::output::Render;
use crate::status::{Page, Shows, Status, no_lander_for};

const LOOKS: usize = 25;

fn shown(store: &mut Store, landers: &Landers<'_>) -> Status {
    status(store, &Scripted::new(), at(60), None, landers, None).unwrap()
}

fn waiting(shown: &Status) -> Vec<(Option<&str>, Vec<UnitId>)> {
    shown
        .needs_the_owner
        .no_lander
        .iter()
        .map(|line| (line.scope.as_deref(), line.units.clone()))
        .collect()
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "reads who holds a lock from /proc")]
fn units_that_wait_to_land_with_no_lander_wait_on_the_owner_until_one_runs() {
    let db = Db::new();
    let mut store = db.store();
    let (first, _) = ready_to_land(&mut store, "print the greeting", None, 1);
    let (second, _) = ready_to_land(&mut store, "parse the greeting", None, 2);

    let without = shown(&mut store, &NO_SCOPES);
    let line = format!(
        "2 units wait to land on main since {}, and no lander runs to land them. Run `lander`, or `up --lanes 1` for a run that keeps a lander beside its lanes.",
        crate::status::clock_time(at(1))
    );
    let text = without.human();
    assert!(
        text.starts_with(&format!("waits on the operator:\n  {line}\n")),
        "{text}"
    );
    let json = serde_json::to_value(&without).unwrap();
    assert_eq!(
        json["needs_the_owner"]["no_lander"],
        serde_json::json!([{"scope": null, "units": [first, second], "since": at(1), "left_down": null}])
    );
    assert_eq!(
        no_lander_for(&mut store, &NO_SCOPES, second).unwrap(),
        Some(line)
    );

    let lander = lane::hold_lander(store.state_dir(), "main", None).unwrap();
    Tracker::new(&mut store)
        .take(at(3), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    let busy = shown(&mut store, &NO_SCOPES);
    assert_eq!(
        (busy.counts["landing"], busy.counts["ready_to_land"]),
        (1, 1)
    );
    assert!(waiting(&busy).is_empty(), "{busy:?}");
    assert!(busy.human().starts_with("nothing waits on the operator\n"));
    assert_eq!(no_lander_for(&mut store, &NO_SCOPES, second).unwrap(), None);

    drop(lander);
    assert_eq!(
        waiting(&shown(&mut store, &NO_SCOPES)),
        [(None, vec![first, second])],
        "a unit whose lander died while landing it needs the next one too"
    );
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "reads who holds a lock from /proc")]
fn a_lander_of_another_branch_or_scope_does_not_hide_a_unit_that_waits() {
    let db = Db::new();
    let mut store = db.store();
    let (zelda, _) = ready_to_land(&mut store, "zelda", Some("zelda"), 1);
    let (link, _) = ready_to_land(&mut store, "link", Some("link"), 2);
    let (shared, _) = ready_to_land(&mut store, "shared", None, 3);
    let scopes = zelda_and_link();
    let landers = Landers {
        branch: "main",
        scopes: Some(&scopes),
        landing_limit: lane::LANDING_LIMIT,
        fetched_base: None,
    };
    let state_dir = store.state_dir().to_path_buf();
    let _elsewhere = lane::hold_lander(&state_dir, "release", Some("link")).unwrap();
    let _zelda = lane::hold_lander(&state_dir, "main", Some("zelda")).unwrap();

    let without = shown(&mut store, &landers);
    assert_eq!(
        waiting(&without),
        [(Some("link"), vec![link]), (Some("shared"), vec![shared])]
    );
    let text = without.human();
    assert!(
        text.contains("  1 unit waits to land on main in scope link since ")
            && text.contains("no lander runs to land it. Run `lander --scope link`, or `up")
            && text.contains("Run `lander --scope shared`, or `up"),
        "{text}"
    );
    assert_eq!(no_lander_for(&mut store, &landers, zelda).unwrap(), None);

    let _link = lane::hold_lander(&state_dir, "main", Some("link")).unwrap();
    let _shared = lane::hold_lander(&state_dir, "main", Some("shared")).unwrap();
    assert!(waiting(&shown(&mut store, &landers)).is_empty());
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "reads who holds a lock from /proc")]
fn an_open_run_starts_its_landers_so_only_one_left_down_waits_on_the_owner() {
    let db = Db::new();
    let mut store = db.store();
    let run = up(&mut store, 0);
    ready_to_land(&mut store, "zelda", Some("zelda"), 1);
    let (shared, _) = ready_to_land(&mut store, "shared", Some("shared"), 2);
    let scopes = zelda_and_link();
    let landers = Landers {
        branch: "main",
        scopes: Some(&scopes),
        landing_limit: lane::LANDING_LIMIT,
        fetched_base: None,
    };
    assert!(waiting(&shown(&mut store, &landers)).is_empty());

    Runs::new(&mut store)
        .leave_down(run.id, tracker::LANDER_SEAT, "it died twice", || at(3))
        .unwrap();
    let down = shown(&mut store, &landers);
    assert_eq!(waiting(&down), [(Some("shared"), vec![shared])]);
    let text = down.human();
    assert!(
        text.contains("The run's lander was left down: it died twice. Run `lander --scope shared`, or `up` to have the run start its lander again."),
        "{text}"
    );

    let _by_hand = lane::hold_lander(store.state_dir(), "main", Some("shared")).unwrap();
    assert!(waiting(&shown(&mut store, &landers)).is_empty());
}

#[test]
fn the_page_says_that_no_lander_runs_even_with_titles_only() {
    let db = Db::new();
    let mut store = db.store();
    ready_to_land(&mut store, "print the greeting", None, 1);
    let status = shown(&mut store, &NO_SCOPES);
    for (shows, says_what_to_do) in [(Shows::Everything, true), (Shows::TitlesOnly, false)] {
        let html = Page::of("toy", &status, &mut store, shows, TimeZone::UTC)
            .unwrap()
            .html();
        assert!(
            html.contains("1 unit waits to land on main, and no lander runs"),
            "{html}"
        );
        assert!(!html.contains("Nothing waits for you."), "{html}");
        assert_eq!(html.contains("up --lanes 1"), says_what_to_do, "{html}");
    }
}

#[test]
fn a_lander_that_starts_while_status_looks_always_gets_its_lock_at_the_first_try() {
    let db = Db::new();
    let mut store = db.store();
    ready_to_land(&mut store, "print the greeting", None, 1);
    let path = lane::hold_lander(store.state_dir(), "main", None)
        .unwrap()
        .path()
        .to_path_buf();
    let looked = AtomicBool::new(false);
    let refused = std::thread::scope(|threads| {
        let starts = threads.spawn(|| {
            let mut refused = 0;
            while !looked.load(Ordering::Relaxed) {
                let lock = File::open(&path).unwrap();
                match lock.try_lock() {
                    Ok(()) => lock.unlock().unwrap(),
                    Err(TryLockError::WouldBlock) => refused += 1,
                    Err(TryLockError::Error(error)) => panic!("{error}"),
                }
            }
            refused
        });
        for _ in 0..LOOKS {
            shown(&mut store, &NO_SCOPES);
        }
        looked.store(true, Ordering::Relaxed);
        starts.join().unwrap()
    });
    assert_eq!(
        refused, 0,
        "status took the lander's lock: read who holds it with lane::sees_a_lander, not lane::lander_gone"
    );
    assert_eq!(waiting(&shown(&mut store, &NO_SCOPES)).len(), 1);
}
