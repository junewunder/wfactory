use serde_json::{Value, json};

use super::*;
use crate::guard::at_git::KindOfAct;
use crate::hook::{App, Call};

const BY: AllowedBy<'static> = AllowedBy {
    name: "owner",
    why: "it is my own scratch folder",
};

struct World {
    state: tempfile::TempDir,
    began: Timestamp,
}

impl World {
    fn new() -> World {
        World {
            state: tempfile::tempdir().unwrap(),
            began: Timestamp::from_second(1_700_000_000).unwrap(),
        }
    }

    fn at(&self, minute: i64) -> Timestamp {
        self.began + SignedDuration::from_mins(minute)
    }

    fn settles(&self, minute: i64, event: &Event, refused_by: &[&str]) -> Settled {
        self.settles_doing(minute, event, refused_by, &[])
    }

    fn settles_doing(
        &self,
        minute: i64,
        event: &Event,
        refused_by: &[&str],
        in_git: &[ActIn],
    ) -> Settled {
        let will_do_in_git = || in_git.iter().cloned().collect();
        let asked_by = AskedBy::TheApp {
            will_do_in_git: &will_do_in_git,
        };
        self.settles_as_asked(minute, asked_by, event, refused_by)
    }

    fn git_passes(&self, minute: i64, act: &ActIn, refused_by: &[&str]) -> bool {
        let event = runs("s1", json!({"command": "git's own hook"}));
        let asked_by = AskedBy::Git(act.clone());
        let settled = self.settles_as_asked(minute, asked_by, &event, refused_by);
        settled.code.is_none()
    }

    fn settles_as_asked(
        &self,
        minute: i64,
        asked_by: AskedBy<'_>,
        event: &Event,
        refused_by: &[&str],
    ) -> Settled {
        let call = RefusedCall {
            asked_by,
            event,
            refused_by: refused_by.iter().map(|name| (*name).to_owned()).collect(),
            words: Some(String::from("fold --wet")),
        };
        settle(call, self.state.path(), self.at(minute))
    }

    fn code(&self, minute: i64, event: &Event, refused_by: &[&str]) -> String {
        let settled = self.settles(minute, event, refused_by);
        assert!(settled.silent.is_empty(), "{settled:?}");
        settled.code.unwrap()
    }

    fn passes(&self, minute: i64, event: &Event, refused_by: &[&str]) -> bool {
        self.settles(minute, event, refused_by).code.is_none()
    }

    fn allows(&self, minute: i64, code: &str, allowance: Allowance) -> anyhow::Result<Refusal> {
        allow(self.state.path(), code, allowance, BY, self.at(minute))
    }

    fn refuses_to_allow(&self, minute: i64, code: &str) -> String {
        let refused = self.allows(minute, code, Allowance::Once).unwrap_err();
        refused.to_string()
    }
}

fn runs(session: &str, input: Value) -> Event {
    Event {
        app: App::ClaudeCode,
        session: session.to_owned(),
        subagent: None,
        folder: PathBuf::from("/repo"),
        step: None,
        permission_mode: None,
        moment: Moment::BeforeTool(Call {
            id: None,
            tool: String::from("Bash"),
            input,
        }),
    }
}

fn wet(session: &str) -> Event {
    runs(session, json!({"command": "fold --wet"}))
}

#[test]
fn an_allowed_call_passes_once_and_only_as_the_same_call() {
    let world = World::new();
    let code = world.code(0, &wet("s1"), &["g"]);
    world.allows(1, &code, Allowance::Once).unwrap();
    let mut elsewhere = wet("s1");
    elsewhere.folder = PathBuf::from("/other");
    for other in [
        runs("s1", json!({"command": "fold --wet twice"})),
        runs(
            "s1",
            json!({"command": "fold --wet", "run_in_background": true}),
        ),
        elsewhere,
        wet("s2"),
    ] {
        assert!(!world.passes(2, &other, &["g"]), "{other:?}");
    }
    let told_otherwise = runs(
        "s1",
        json!({"timeout": 9, "description": "Fold it", "command": "fold --wet"}),
    );
    assert!(world.passes(3, &told_otherwise, &["g"]));
    assert_ne!(world.code(4, &wet("s1"), &["g"]), code);
    assert!(world.refuses_to_allow(5, &code).contains("once"));
}

#[test]
fn a_call_refused_again_before_it_is_allowed_keeps_its_code_and_two_sessions_never_share_one() {
    let world = World::new();
    let first = world.code(0, &wet("s1"), &["g"]);
    assert_eq!(world.code(20, &wet("s1"), &["g"]), first);
    let second = world.code(20, &wet("s2"), &["g"]);
    assert_ne!(first, second);
    world.allows(45, &first, Allowance::Once).unwrap();
    assert!(!world.passes(46, &wet("s2"), &["g"]));
    assert!(world.passes(46, &wet("s1"), &["g"]));
}

#[test]
fn a_code_and_an_allowance_each_end_after_half_an_hour_and_the_open_codes_are_named() {
    let world = World::new();
    let late = world.code(0, &wet("s1"), &["g"]);
    let open = world.code(10, &wet("s2"), &["g"]);
    for (code, why) in [(late.as_str(), "expired"), ("zzzzz", "no refusal")] {
        let said = world.refuses_to_allow(30, code);
        assert!(said.contains(why), "{said}");
        assert!(
            said.contains(&open) && said.contains("fold --wet"),
            "{said}"
        );
    }
    world.allows(39, &open, Allowance::Once).unwrap();
    let said = world.refuses_to_allow(40, &open);
    assert!(said.contains("allowed already"), "{said}");
    assert!(!world.passes(69, &wet("s2"), &["g"]));
    let said = world.refuses_to_allow(60 * 48, "zzzzz");
    assert!(said.contains("No refusal can be allowed now"), "{said}");
}

#[test]
fn a_guard_kept_quiet_says_nothing_of_any_call_in_that_session_until_its_time_is_over() {
    let world = World::new();
    let code = world.code(0, &wet("s1"), &["g"]);
    let two_hours = Allowance::QuietFor(SignedDuration::from_hours(2));
    world.allows(0, &code, two_hours).unwrap();
    let other = runs("s1", json!({"command": "fold --wet twice"}));
    for _ in 0..2 {
        assert!(world.passes(119, &other, &["g"]));
    }
    assert!(world.settles(119, &other, &[]).silent.contains("g"));
    assert!(!world.passes(119, &other, &["g", "h"]));
    assert!(!world.passes(119, &wet("s2"), &["g"]));
    assert!(!world.passes(120, &other, &["g"]));
}

#[test]
fn one_code_covers_every_guard_that_refused_and_waits_for_one_that_did_not_yet() {
    let world = World::new();
    let both = world.code(0, &wet("s1"), &["g", "h"]);
    world.allows(1, &both, Allowance::Once).unwrap();
    let third = world.settles(2, &wet("s1"), &["g", "h", "i"]).code.unwrap();
    world.allows(3, &third, Allowance::Once).unwrap();
    assert!(world.passes(4, &wet("s1"), &["g", "h", "i"]));
    assert!(!world.passes(5, &wet("s1"), &["g"]));
}

#[test]
fn no_code_is_given_for_a_call_that_would_allow_another() {
    let world = World::new();
    let settled = world.settles(0, &wet("s1"), &["g", crate::guard::ALLOWS_ITSELF]);
    assert_eq!(settled, Settled::default());
}

#[test]
fn what_an_allowed_call_does_in_git_passes_one_hook_of_its_kind_in_its_checkout() {
    let act = |kind, checkout: &str| ActIn::new(kind, Path::new(checkout));
    let commit = act(KindOfAct::Commit, "/no-repo");
    let push = act(KindOfAct::Push, "/no-repo");
    let elsewhere = act(KindOfAct::Commit, "/no-other");
    let world = World::new();
    let lets_run = |minute, does: &[ActIn]| {
        let code = world.code(minute, &wet("s1"), &["g", "h"]);
        world.allows(minute, &code, Allowance::Once).unwrap();
        let settled = world.settles_doing(minute, &wet("s1"), &["g", "h"], does);
        assert_eq!(settled.code, None);
        code
    };
    lets_run(0, &[]);
    assert!(!world.git_passes(0, &commit, &["g"]));

    let code = lets_run(1, &[commit.clone(), push.clone()]);
    assert!(!world.git_passes(2, &elsewhere, &["g"]));
    assert!(!world.git_passes(2, &commit, &["g", "i"]));
    assert!(!world.passes(2, &wet("s1"), &["g"]));
    assert!(world.git_passes(2, &commit, &["g", "h"]));
    assert!(!world.git_passes(2, &commit, &["g"]));
    assert!(world.refuses_to_allow(3, &code).contains("once"));
    assert!(world.git_passes(3, &push, &["h"]));
    assert!(!world.git_passes(3, &push, &["h"]));

    lets_run(20, std::slice::from_ref(&push));
    assert!(!world.git_passes(30, &push, &["g"]));
}

#[test]
fn a_file_nobody_can_read_leaves_the_call_refused_with_a_new_code() {
    let world = World::new();
    let code = world.code(0, &wet("s1"), &["g"]);
    let file = kept_for(world.state.path(), "s1").file;
    std::fs::write(&file, "{").unwrap();
    assert!(world.refuses_to_allow(1, &code).contains("no refusal"));
    let code = world.code(2, &wet("s1"), &["g"]);
    world.allows(3, &code, Allowance::Once).unwrap();
}

#[test]
fn only_the_sessions_asked_for_are_forgotten() {
    let world = World::new();
    for session in ["s1", "s2"] {
        world.code(0, &wet(session), &["g"]);
    }
    forget_refusals(world.state.path(), |kept| Ok(kept.session == "s1")).unwrap();
    let left = kept_refusals(world.state.path()).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].session, "s2");
}

#[test]
fn a_refusal_nobody_was_told_of_is_taken_back_and_one_told_of_before_stays() {
    let world = World::new();
    let take_back = |settled: &Settled| {
        take_back_the_untold(settled, "s1", world.state.path(), world.at(0));
    };
    let untold = world.settles(0, &wet("s1"), &["g"]);
    take_back(&untold);
    let refused = world.refuses_to_allow(0, &untold.code.unwrap());
    assert!(refused.contains("no refusal"), "{refused}");
    assert_eq!(kept_refusals(world.state.path()).unwrap(), []);

    let code = world.code(0, &wet("s1"), &["g"]);
    let again = world.settles(0, &wet("s1"), &["g"]);
    assert_eq!(again.code.as_ref(), Some(&code));
    take_back(&again);
    world.allows(0, &code, Allowance::Once).unwrap();
}
