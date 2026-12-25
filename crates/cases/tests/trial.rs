#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use cases::{RecordedAnswer, Reply, Resumed, Trial, TrialEnded};
use jiff::Timestamp;
use serde_json::{Value, json};
use test_services::Scripted;
use tracker::{Cause, On, QuestionId, QuestionRef, Standing, Stands, UnitId, Waiting};
use wf::UnitState;

const FACTORY: &str = r#"#!/bin/sh
at=$(dirname "$0")
case "$*" in
  *'tracker add'*) echo '{"id": 1}' ;;
  *'question show'*) echo '{"question": {"id": 4, "name": null, "title": "Greet whom?", "detail": "", "options": [], "default": null, "asked_by": null, "created_at": "1970-01-01T00:00:00Z", "resolution": null, "waiting": 1}, "units": []}' ;;
  *'tracker show'*) exec cat "$at/shown-$(cat "$at/lanes" "$at/answers" 2>/dev/null | wc -l | tr -d ' ').json" ;;
  *'tracker answer'*)
    if [ -e "$at/dies-answering" ]; then rm "$at/dies-answering"; exit 1; fi
    echo "$*" >> "$at/answers" ;;
  lane*)
    echo ran >> "$at/lanes"
    tree="$WF_STATE_DIR/work/unit-1-a1"
    [ -d "$tree" ] || git worktree add -q --detach "$tree" ;;
  *) echo "unexpected: $*" >&2; exit 1 ;;
esac
"#;

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn shown(state: UnitState, note: &str, waiting: Option<&Waiting>) -> Value {
    let mut shown = json!({
        "unit": {"state": state.to_string(), "attempt": 1},
        "transitions": [{"cause": Cause::Unclassified, "note": note}],
    });
    if let Some(waiting) = waiting {
        shown["waiting"] = json!(waiting);
    }
    shown
}

fn waits_on(on: On) -> Value {
    let waiting = Waiting {
        unit: UnitId(1),
        attempt: 1,
        effect: 1,
        since: Timestamp::UNIX_EPOCH,
        wake_on_stalled: false,
        give_up_at: None,
        things: vec![Standing {
            on,
            title: String::from("what it waits on"),
            stands: Stands::Going {
                now: String::from("not ended"),
            },
        }],
        over: false,
        gave_up: false,
        unread_from_another_build: false,
    };
    shown(UnitState::Waiting, "waits", Some(&waiting))
}

struct Fixture {
    dir: tempfile::TempDir,
    base: String,
}

impl Fixture {
    fn shows(shows: impl FnOnce(&str) -> Vec<Value>) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let repository = at("repository");
        std::fs::create_dir(&repository).unwrap();
        git(&repository, &["init", "-q"]);
        git(
            &repository,
            &["commit", "-q", "--allow-empty", "-m", "base"],
        );
        let base = git(&repository, &["rev-parse", "HEAD"]);
        std::fs::write(at("frozen.json"), r#"{"title": "Greet the world"}"#).unwrap();
        os::write_program(at("factory"), FACTORY).unwrap();
        let mut added = shown(UnitState::Queued, "", None);
        added["unit"]["attempt"] = json!(0);
        for (index, show) in std::iter::once(added).chain(shows(&base)).enumerate() {
            std::fs::write(at(&format!("shown-{index}.json")), show.to_string()).unwrap();
        }
        Fixture { dir, base }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn with_trial<T>(
        &self,
        recorded_answer: Option<&RecordedAnswer>,
        does: impl FnOnce(&Trial<'_>) -> T,
    ) -> T {
        does(&Trial {
            factory: &self.at("factory"),
            repository: &self.at("repository"),
            base: &self.base,
            assignment: &self.at("frozen.json"),
            arm: None,
            gate: None,
            world: &self.at("world"),
            recorded_answer,
            kept: None,
            caller_env: BTreeMap::from([("PATH".into(), std::env::var_os("PATH").unwrap())]),
        })
    }

    fn lines(&self, name: &str) -> Vec<String> {
        let text = std::fs::read_to_string(self.at(name)).unwrap();
        text.lines().map(String::from).collect()
    }
}

fn trial_shown_after_each_lane(shows: impl FnOnce(&str) -> Vec<Value>) -> (TrialEnded, usize) {
    let fixture = Fixture::shows(shows);
    let ended = fixture.with_trial(None, |trial| trial.run(Timestamp::UNIX_EPOCH).unwrap());
    (ended, fixture.lines("lanes").len())
}

#[test]
fn a_runner_that_died_giving_the_answer_gives_the_same_one_when_it_resumes() {
    let fixture = Fixture::shows(|base| {
        vec![
            waits_on(On::Question(QuestionRef::Id(QuestionId(4)))),
            shown(
                UnitState::Done,
                &format!("finished: handed in {base}"),
                None,
            ),
        ]
    });
    let answer = |note: &str| RecordedAnswer {
        option: None,
        note: String::from(note),
    };
    std::fs::write(fixture.at("dies-answering"), "").unwrap();
    let first = answer("everyone");
    fixture.with_trial(Some(&first), |trial| {
        trial.run(Timestamp::UNIX_EPOCH).unwrap_err()
    });
    let tree = fixture.at("world/state/work/unit-1-a1");
    std::fs::write(tree.join("later.txt"), "").unwrap();

    let begun = cases::begun(&fixture.at("world")).unwrap().unwrap();
    let edited = answer("nobody");
    std::fs::write(fixture.at("world/state/state.db"), "").unwrap();
    let resumed = fixture.with_trial(Some(&edited), |trial| {
        trial.resume(&begun, &Scripted::new()).unwrap()
    });
    let Resumed::Ended(ended) = resumed else {
        panic!("{resumed:?}");
    };
    assert_eq!(ended.state, UnitState::Done, "{ended:?}");
    let [asked] = &ended.asked[..] else {
        panic!("{ended:?}");
    };
    assert_eq!(asked.reply, Reply::Answer(first));
    assert_eq!(asked.changed_paths, [""; 0]);
    assert_eq!(
        fixture.lines("answers"),
        ["tracker answer q:4 --note=everyone"]
    );
}

#[test]
fn a_unit_the_lane_left_waiting_on_a_job_is_worked_to_its_end() {
    let mut handed_in = String::new();
    let (ended, lanes) = trial_shown_after_each_lane(|base| {
        handed_in = base.to_owned();
        let job = || waits_on(On::Job(jobs::JobId(3)));
        vec![
            job(),
            job(),
            shown(
                UnitState::Done,
                &format!("finished: handed in {base}"),
                None,
            ),
        ]
    });
    assert_eq!(ended.state, UnitState::Done, "{ended:?}");
    assert_eq!(ended.handed_in, Some(handed_in));
    assert_eq!(lanes, 3);
}

#[test]
fn a_unit_waiting_on_the_owners_answer_is_how_the_trial_ended() {
    let (ended, lanes) = trial_shown_after_each_lane(|_| {
        vec![waits_on(On::Question(QuestionRef::Id(QuestionId(4))))]
    });
    assert_eq!(ended.state, UnitState::Waiting, "{ended:?}");
    assert_eq!(ended.handed_in, None);
    assert_eq!(lanes, 1);
    let [asked] = &ended.asked[..] else {
        panic!("{ended:?}");
    };
    assert_eq!(asked.question, "Greet whom?");
    assert!(asked.unanswered().is_some(), "{asked:?}");
}

#[test]
fn a_unit_handed_back_ends_the_trial_and_is_not_attempted_again() {
    let why = "the session ended without submitting";
    let (ended, lanes) = trial_shown_after_each_lane(|_| vec![shown(UnitState::Queued, why, None)]);
    assert_eq!(ended.state, UnitState::Queued, "{ended:?}");
    assert_eq!(ended.note, why);
    assert_eq!(ended.handed_in, None);
    assert_eq!(lanes, 1);
}

#[test]
fn a_unit_no_lane_has_taken_yet_is_offered_again() {
    let (ended, lanes) = trial_shown_after_each_lane(|_| {
        let mut untaken = shown(UnitState::Queued, "", None);
        untaken["unit"]["attempt"] = json!(0);
        vec![
            untaken,
            shown(UnitState::Stuck, "can't: nobody to greet", None),
        ]
    });
    assert_eq!(ended.state, UnitState::Stuck, "{ended:?}");
    assert_eq!(lanes, 2);
}
