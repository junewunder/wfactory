use std::sync::{Arc, Mutex};

use tracker::{Cause, Tracker};
use wf::{Outcome, json};

use super::support::{self, Harness, Reading, Readings, SessionPlan, exited};
use super::{FAILED, Factory, GATE, passes, stops};
use crate::approach::GATHERED;
use lane::{Clock, Submitted};

const POLLING: &str =
    "The bell polls the door, so it rings late. A new try has to wait for the door.";
const LOCKED: &str = "The bell waits under the lamp's lock. A new try has to ring without a lock.";
const TOO_MANY: &str = "The bell rings from a thread of its own. A new try has to need no thread.";
const RINGS_TWICE: &str = "crates/bell/src/ring.rs:3 rings twice when the door is open.";

const RENAME: &str = "Name the bell after the door.";

const BY_POLLING: &str = "crates/bell/src/polling.rs";
const BY_WAITING: &str = "crates/bell/src/waiting.rs";
const BY_THREAD: &str = "crates/bell/src/thread.rs";

pub(super) const MUST_CHOOSE: &str = "If you would send it back again, choose.";

fn another(why: &str) -> SessionPlan {
    SessionPlan::says(Submitted::AnotherApproach, why)
}

fn asks_for(findings: &str) -> SessionPlan {
    SessionPlan::says(Submitted::Fix, findings)
}

struct Gated {
    commit: String,
    bells: Vec<String>,
}

impl Gated {
    fn of(tree: &std::path::Path) -> Gated {
        Gated {
            commit: support::git(tree, &["rev-parse", "HEAD"]),
            bells: bells_in(tree),
        }
    }
}

struct Watched {
    factory: Factory,
    readings: Readings,
    gated: Arc<Mutex<Vec<Gated>>>,
}

impl Watched {
    fn new() -> Watched {
        Watched::over(Factory::new(&[], None))
    }

    fn over(factory: Factory) -> Watched {
        let gated = Arc::new(Mutex::new(Vec::new()));
        let seen = gated.clone();
        factory.harness.check_does(GATE, move |spec| {
            seen.lock().unwrap().push(Gated::of(&spec.dir));
            vec![exited(0)]
        });
        Watched {
            factory,
            readings: Readings::default(),
            gated,
        }
    }

    fn plans(&self, plans: Vec<SessionPlan>) -> &Watched {
        for plan in plans {
            self.factory.session(SessionPlan {
                reads_what_its_prompt_names: Some(self.readings.clone()),
                ..plan
            });
        }
        self
    }

    fn harness(&self) -> &Harness {
        &self.factory.harness
    }

    fn prompts(&self) -> Vec<String> {
        support::starts_of(self.harness(), "claude")
            .iter()
            .map(support::prompt_of)
            .collect()
    }

    fn accounts(&self) -> Vec<Reading> {
        let mut read = self.readings.lock().unwrap().clone();
        read.retain(|one| one.path.ends_with(GATHERED));
        read
    }

    fn gated_commits(&self) -> Vec<String> {
        let gated = self.gated.lock().unwrap();
        gated.iter().map(|one| one.commit.clone()).collect()
    }

    fn gated_bells(&self) -> Vec<Vec<String>> {
        let gated = self.gated.lock().unwrap();
        gated.iter().map(|one| one.bells.clone()).collect()
    }

    fn lands(&self) {
        let settled = self.factory.work();
        assert!(
            matches!(settled.last().unwrap().ended, Ok(Outcome::Landed(_))),
            "{settled:?}"
        );
    }

    fn stuck_on(&self) -> Cause {
        let store = self.harness().store();
        let mut stuck = tracker::stuck_units(store.sql().unwrap()).unwrap();
        stuck.pop().unwrap().cause
    }

    fn ends_stuck(&self) -> String {
        let settled = self.factory.work();
        match &settled.last().unwrap().ended {
            Ok(Outcome::Cant { why }) => why.clone(),
            other => panic!("the unit is stuck: {other:?}"),
        }
    }
}

fn bells_in(tree: &std::path::Path) -> Vec<String> {
    support::git(tree, &["ls-files", "--cached", "--others", "crates/bell"])
        .lines()
        .map(str::to_owned)
        .collect()
}

fn in_order(text: &str, parts: &[&str]) {
    parts.iter().fold(0, |from, part| {
        let at = text[from..]
            .find(part)
            .unwrap_or_else(|| panic!("{part:?} is missing or out of order in:\n{text}"));
        from + at + part.len()
    });
}

#[test]
fn the_reviewer_and_the_fix_session_of_the_second_try_are_given_what_the_first_did_and_leave_it() {
    let watched = Watched::new();
    std::fs::write(watched.factory.gh_state.join("checks"), FAILED).unwrap();
    watched.plans(vec![
        SessionPlan::writes(BY_POLLING, "// one\n"),
        asks_for(RINGS_TWICE),
        SessionPlan::writes(BY_POLLING, "// two\n"),
        another(POLLING),
        SessionPlan::writes(BY_WAITING, "// waits\n"),
        passes(),
        stops(),
    ]);
    watched.factory.work_until_it_opens();
    let accounts = watched.accounts();
    let [session, .., reviewer] = &accounts[..] else {
        panic!("the new session and its reviewer read it: {accounts:?}");
    };
    assert_eq!(session.content, reviewer.content);
    in_order(
        &reviewer.content,
        &[BY_POLLING, "Review 1 asked for fixes", RINGS_TWICE, POLLING],
    );
    let prompts = watched.prompts();
    let asked = prompts.last().unwrap();
    assert!(
        asked.contains("Do not ask for something an earlier review had sent back."),
        "{asked}"
    );
    assert!(!asked.contains(MUST_CHOOSE), "{asked}");
    let why = watched.ends_stuck();
    in_order(&why, &["# Every try at it", POLLING, BY_WAITING]);
}

#[test]
fn a_third_new_approach_is_refused_with_the_account_of_every_try_and_a_requeue_keeps_the_work_and_gets_none()
 {
    let watched = Watched::new();
    watched.plans(vec![
        SessionPlan::writes(BY_POLLING, "// polls\n"),
        another(POLLING),
        SessionPlan::writes(BY_WAITING, "// waits\n"),
        another(LOCKED),
        SessionPlan::writes(BY_THREAD, "// a thread\n"),
        another(TOO_MANY),
    ]);
    let why = watched.ends_stuck();
    assert_eq!(
        watched.gated_bells(),
        [[BY_POLLING], [BY_WAITING], [BY_THREAD]]
    );
    assert_eq!(watched.prompts().len(), 6);
    in_order(
        &why,
        &[
            "this unit has had the two it gets",
            BY_POLLING,
            POLLING,
            BY_WAITING,
            LOCKED,
            BY_THREAD,
            TOO_MANY,
        ],
    );
    let last = watched.prompts().pop().unwrap();
    assert!(last.contains("had every new approach it gets"), "{last}");

    Tracker::new(&mut watched.harness().store())
        .requeue(
            tracker::UnitId(1),
            "the thread is fine",
            watched.harness().clock.now(),
        )
        .unwrap();
    watched.plans(vec![
        SessionPlan::writes(BY_THREAD, "// the same thread\n"),
        another(TOO_MANY),
    ]);
    let why = watched.ends_stuck();
    assert_eq!(watched.gated_bells()[3], [BY_THREAD]);
    assert_eq!(why.matches(TOO_MANY).count(), 2, "{why}");
    let requeued = &watched.prompts()[6];
    assert!(!requeued.contains("This is a new try"), "{requeued}");
    assert!(requeued.contains(GATHERED), "{requeued}");
}

#[test]
fn a_restart_anywhere_in_a_new_try_carries_on_with_it() {
    let started = |harness: &Harness| support::starts_of(harness, "claude").len();
    let killed_at = |stops_at: usize, command: &'static str| {
        let watched = Watched::new();
        watched.plans(vec![
            SessionPlan::writes(BY_POLLING, "// polls\n"),
            another(POLLING),
            SessionPlan::writes(BY_WAITING, "// waits\n"),
            passes(),
        ]);
        let os = watched.harness().os.clone();
        let killed = support::killed_after(
            move |args| {
                os.starts()
                    .iter()
                    .filter(|it| it.command[0] == "claude")
                    .count()
                    == stops_at
                    && args.contains(command)
            },
            || {
                watched.factory.work_until_it_opens();
            },
        );
        assert!(killed, "git {command} never ran after {stops_at} sessions");
        watched.factory.work_until_it_opens();
        assert_eq!(started(watched.harness()), 4, "killed after git {command}");
        assert_eq!(
            watched.gated_bells().last().unwrap(),
            &[BY_WAITING],
            "killed after git {command}"
        );
        let accounts = watched.accounts();
        let last = accounts.last().unwrap();
        assert!(last.content.contains(POLLING), "{accounts:?}");
    };
    for (stops_at, command) in [(2, "read-tree"), (2, "commit"), (3, "commit")] {
        killed_at(stops_at, command);
    }
}

#[test]
fn a_new_try_starts_a_new_session_on_a_clean_tree_and_a_new_attempt_in_its_middle_keeps_its_work() {
    let watched = Watched::new();
    watched.plans(vec![
        SessionPlan::writes(BY_POLLING, "// polls\n"),
        another(POLLING),
        SessionPlan::writes(BY_WAITING, "// waits\n"),
        asks_for(RINGS_TWICE),
        stops(),
    ]);
    let why = watched.ends_stuck();
    in_order(&why, &["# Every try at it", POLLING, RINGS_TWICE]);
    assert_eq!(watched.gated_bells(), [[BY_POLLING], [BY_WAITING]]);
    let given_up = &watched.gated_commits()[0];
    let starts = support::starts_of(watched.harness(), "claude");
    let session = &watched.prompts()[2];
    assert!(session.contains(GATHERED), "{session}");
    assert!(session.contains(given_up), "{session}");
    assert!(
        support::arg_after(&starts[2], "--resume").is_none(),
        "the new try is not told in the old session: {:?}",
        starts[2].command
    );
    let accounts = watched.accounts();
    in_order(
        &accounts[0].content,
        &[
            given_up,
            "> wrote crates/bell/src/polling.rs",
            BY_POLLING,
            POLLING,
        ],
    );
    let kept = support::git(
        &watched.harness().root,
        &["show", &format!("{given_up}:{BY_POLLING}")],
    );
    assert_eq!(kept, "// polls");

    Tracker::new(&mut watched.harness().store())
        .requeue(tracker::UnitId(1), "go on", watched.harness().clock.now())
        .unwrap();
    watched.plans(vec![
        SessionPlan::writes("crates/bell/src/once.rs", "// once\n"),
        passes(),
    ]);
    watched.factory.work_until_it_opens();
    assert_eq!(
        watched.gated_bells().last().unwrap(),
        &["crates/bell/src/once.rs", BY_WAITING]
    );
    let last = watched.accounts().pop().unwrap();
    assert_eq!(last.attempt, 2);
    assert!(last.content.contains(POLLING), "{}", last.content);
    assert!(!last.content.contains(RINGS_TWICE), "{}", last.content);
}

#[test]
fn a_try_whose_last_fixes_get_a_session_on_the_pull_request_and_fail_ends_with_every_try_and_the_cause()
 {
    let watched = Watched::new();
    std::fs::write(watched.factory.gh_state.join("checks"), FAILED).unwrap();
    let mut plans = vec![
        SessionPlan::writes(BY_POLLING, "// polls\n"),
        another(POLLING),
        SessionPlan::writes(BY_WAITING, "// waits\n"),
        another(LOCKED),
        SessionPlan::writes(BY_THREAD, "// a thread\n"),
        passes(),
    ];
    let last_fixes = "Say in the report that it rings once.";
    for (ring, findings) in [
        ("// one\n", RINGS_TWICE),
        ("// two\n", RINGS_TWICE),
        ("// three\n", last_fixes),
        ("// four\n", RINGS_TWICE),
    ] {
        plans.push(SessionPlan::writes(BY_THREAD, ring));
        plans.push(asks_for(findings));
    }
    watched.plans(plans);
    let why = watched.ends_stuck();
    in_order(
        &why,
        &[
            "still needs fixing after 4 rounds",
            "# Every try at it",
            POLLING,
            LOCKED,
            BY_THREAD,
            "Review 4 asked for fixes",
            "The check test failed",
        ],
    );
    assert_eq!(why.matches("# Every try at it").count(), 1, "{why}");
    assert_eq!(watched.stuck_on(), Cause::FixRounds);
    let prompts = watched.prompts();
    let (must_choose, others): (Vec<&String>, Vec<&String>) =
        prompts.iter().partition(|it| it.contains(MUST_CHOOSE));
    assert_eq!(must_choose.len(), 2, "{prompts:#?}");
    let given_the_last = others.iter().filter(|it| it.contains(last_fixes));
    assert_eq!(given_the_last.count(), 1, "{prompts:#?}");
}

#[test]
fn another_approach_asked_of_a_fix_on_the_pull_request_starts_over_there_with_the_change_requested()
{
    let watched = Watched::new();
    let requested = json!([{
        "id": "PRR_1",
        "author": {"login": "keeper"},
        "body": RENAME,
        "state": "CHANGES_REQUESTED",
        "commit": {"oid": "HEAD_OF_IT"}
    }]);
    std::fs::write(
        watched.factory.gh_state.join("reviews_on_opening"),
        requested.to_string(),
    )
    .unwrap();
    watched.plans(vec![
        SessionPlan::writes(BY_POLLING, "// polls\n"),
        passes(),
        SessionPlan::writes(BY_POLLING, "// polls the door\n"),
        another(POLLING),
        SessionPlan::writes(BY_WAITING, "// waits\n"),
        another(LOCKED),
        SessionPlan::writes(BY_THREAD, "// the door's thread\n"),
        passes(),
    ]);
    watched.lands();
    let landed = support::git(
        &watched.harness().origin,
        &["ls-tree", "-r", "--name-only", "main", "crates/bell"],
    );
    assert_eq!(landed, BY_THREAD);
    let accounts = watched.accounts();
    assert!(!accounts.is_empty());
    for account in &accounts {
        in_order(&account.content, &[RENAME, POLLING]);
        assert_eq!(account.content.matches(RENAME).count(), 1, "{account:?}");
    }
    let prompts = watched.prompts();
    assert_eq!(prompts.len(), 8, "{prompts:#?}");
    for told in &prompts[4..] {
        assert!(told.contains(GATHERED), "{told}");
        assert!(told.contains("the pull request asked for"), "{told}");
    }
}

#[test]
fn a_new_try_in_a_later_attempt_is_planned_afresh_and_no_planner_brings_the_old_code_back() {
    let payload = json!({"repo": "o/r", "number": 42, "arm": "current+three-plans"});
    let watched = Watched::over(Factory::with_payload(&[], None, &payload));
    let planned = |plan: &str| SessionPlan::says(Submitted::Done, plan);
    watched.plans(vec![
        planned("poll"),
        planned("poll often"),
        planned("poll rarely"),
        SessionPlan::writes(BY_POLLING, "// polls\n"),
        asks_for(RINGS_TWICE),
        stops(),
    ]);
    watched.ends_stuck();
    Tracker::new(&mut watched.harness().store())
        .requeue(tracker::UnitId(1), "go on", watched.harness().clock.now())
        .unwrap();
    watched.plans(vec![
        SessionPlan::writes(BY_POLLING, "// polls once\n"),
        another(POLLING),
        planned("wait"),
        planned("wait longer"),
        planned("wait for the door"),
        SessionPlan::writes(BY_WAITING, "// waits\n"),
        passes(),
    ]);
    watched.factory.work_until_it_opens();
    assert_eq!(
        watched.gated_bells(),
        [[BY_POLLING], [BY_POLLING], [BY_WAITING]]
    );
    let prompts = watched.prompts();
    let planners = prompts
        .iter()
        .filter(|prompt| prompt.contains("Plan how to resolve"));
    let told: Vec<bool> = planners.map(|prompt| prompt.contains(GATHERED)).collect();
    assert_eq!(told, [false, false, false, true, true, true]);
    let read = watched.readings.lock().unwrap();
    let plan = read.iter().rfind(|one| one.path.ends_with("plan-3.md"));
    assert_eq!(plan.unwrap().content.trim_end(), "wait for the door");
}
