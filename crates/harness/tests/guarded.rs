#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use support::{git, hooked, logged, session_began, wfactory};
use wf::{Value, json};

const STEP: [&str; 3] = ["1", "2", "7"];
const SESSION: &str = "s1";
const ANOTHER_SESSION: &str = "s2";
const GATE: &str = "cargo xtask check";
const HEAVY: &str = "make a-world-simulation";
const MORE_THAN_ANY_MACHINE_HAS: u64 = 1 << 50;
const TOKEN: &str = concat!("gh", "p_Ab3dE5gH7jK9mN1pQ3sT5vW7xY9zB1cD3fG5");
const LONGEST_FOR_A_PLAIN_CALL: Duration = Duration::from_millis(100);
const TRIES_ON_A_BUSY_MACHINE: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    ALane,
    SomeoneOpened,
}

#[derive(Debug, PartialEq, Eq)]
enum Said {
    Nothing,
    Warning(String),
    Refusal(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wanted {
    Refuses(&'static str),
    Warns(&'static str),
    OnlyWatches,
    HasNothingToSay,
}

use Wanted::{HasNothingToSay, OnlyWatches, Refuses, Warns};

struct Recorded {
    guard: &'static str,
    is_watching: bool,
    before: fn(&World),
    call: fn(&World) -> Value,
    in_a_lane: Wanted,
    in_one_someone_opened: Wanted,
}

struct World {
    dir: tempfile::TempDir,
    who: Who,
}

fn runs(command: &str) -> Value {
    json!({"tool_name": "Bash", "tool_input": {"command": command}})
}

impl World {
    fn new(who: Who) -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
            who,
        };
        let root = world.at("");
        git(&root, &["init", "-q", "--bare", "-b", "main", "origin"]);
        git(&root, &["init", "-q", "-b", "main", "repo"]);
        for (file, text) in [
            ("crates/harness/hook.sh", include_str!("../hook.sh")),
            ("machines/greeting.mmd", "stateDiagram-v2\n"),
            ("Cargo.lock", "version = 4\n"),
            ("tracked", "first\n"),
            ("also-tracked", "first\n"),
        ] {
            world.write(file, text);
        }
        world.git(&["remote", "add", "origin", "../origin"]);
        world.git(&["add", "."]);
        world.git(&["commit", "-q", "-m", "first"]);
        world.git(&["push", "-q", "-u", "origin", "main"]);
        world.git(&["branch", "topic"]);
        std::fs::create_dir(world.state()).unwrap();
        wf::add_unit(&world.state(), "Greet the reader", "", "issue").unwrap();
        let gate: Vec<&str> = GATE.split(' ').collect();
        let gate = json!({
            "name": "xtask_check", "command": gate, "time_limit": "PT30M", "memory_max": null,
        });
        let ask = json!({
            "prompt": "Greet.", "time_limit": "PT1H", "memory_max": null,
            "may_run": [gate], "may_start": [],
        });
        session_began(&world.state(), 7, 1, &ask);
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.at("repo")
    }

    fn state(&self) -> PathBuf {
        self.at("state")
    }

    fn write(&self, file: &str, text: &str) {
        let file = self.repo().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn git(&self, args: &[&str]) {
        git(&self.repo(), args);
    }

    fn hears(&self, event: &str, more: &Value) -> String {
        self.hears_from(self.who, event, more)
    }

    fn another_session_writes(&self, file: &str) {
        let mut call = json!({
            "session_id": ANOTHER_SESSION,
            "tool_name": "Write",
            "tool_use_id": "theirs",
            "tool_input": {"file_path": self.repo().join(file)},
        });
        self.hears_from(Who::SomeoneOpened, "PreToolUse", &call);
        self.write(file, "another session's\n");
        call["tool_response"] = json!({});
        self.hears_from(Who::SomeoneOpened, "PostToolUse", &call);
    }

    fn hears_from(&self, who: Who, event: &str, more: &Value) -> String {
        let mut input = json!({
            "session_id": SESSION,
            "cwd": self.repo(),
            "hook_event_name": event,
        });
        input
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let step = (who == Who::ALane).then_some(STEP);
        let output = hooked(&self.repo(), &self.state(), step, &input);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn starts(&self) {
        self.hears("SessionStart", &json!({"source": "startup"}));
    }

    fn says_before(&self, call: &Value) -> Said {
        let said = self.hears("PreToolUse", call);
        if said.is_empty() {
            return Said::Nothing;
        }
        let said: Value = serde_json::from_str(&said).unwrap();
        let said = &said["hookSpecificOutput"];
        let text = |field: &str| said[field].as_str().unwrap().to_owned();
        if said["permissionDecision"] == "deny" {
            Said::Refusal(text("permissionDecisionReason"))
        } else {
            Said::Warning(text("additionalContext"))
        }
    }

    fn logged(&self, name: &str) -> Vec<Value> {
        if wf::log_path(&self.state()).exists() {
            logged(&self.state(), name)
        } else {
            Vec::new()
        }
    }

    fn guards_that_fired(&self) -> Vec<(String, bool)> {
        self.logged("guard.fired")
            .iter()
            .map(|fired| {
                let guard = fired["guard"].as_str().unwrap().to_owned();
                (guard, fired["watching"] == true)
            })
            .collect()
    }

    fn ran_heavily_as_a_job(&self) {
        let mut store = store::Store::open(
            &self.state().join(wf::DATABASE_FILE),
            uuid::Uuid::from_u128(1),
        )
        .unwrap();
        let manager = test_services::Scripted::new();
        manager.set_available(os::Memory::Known {
            bytes: MORE_THAN_ANY_MACHINE_HAS,
        });
        let request = jobs::Request {
            merge_check: false,
            command: HEAVY.split(' ').map(String::from).collect(),
            dir: self.repo(),
            env: std::collections::BTreeMap::new(),
            output_dir: self.at("jobs"),
            memory_max: None,
            memory_needed: Some(1),
            slots: Vec::new(),
            stop_timeout: Duration::from_secs(10),
            time_limit: None,
            tag: None,
            sandbox: None,
        };
        let at = |second| jiff::Timestamp::from_second(second).unwrap();
        let mut jobs = jobs::Jobs::new(&mut store, &manager);
        let job = jobs.launch(&request, "test", at(1)).unwrap();
        manager.set_peak(&job.name, MORE_THAN_ANY_MACHINE_HAS);
        manager.set(
            &job.name,
            os::Observed::Ended(os::End {
                how: os::How::Exited { code: 0 },
                ended_at: Some(at(2)),
                memory_peak: Some(MORE_THAN_ANY_MACHINE_HAS),
                cpu_ns: None,
                timed_out: false,
                asleep: None,
            }),
        );
        jobs.observe(job.id, at(3)).unwrap();
    }
}

fn nothing(_: &World) {}

fn one_file_changed_before_the_session(world: &World) {
    world.write("tracked", "someone else's\n");
    world.starts();
}

fn recorded() -> Vec<Recorded> {
    let same = |guard, call, wanted| Recorded {
        guard,
        is_watching: false,
        before: nothing,
        call,
        in_a_lane: wanted,
        in_one_someone_opened: wanted,
    };
    let watched = |guard, before, call| Recorded {
        is_watching: true,
        before,
        ..same(guard, call, OnlyWatches)
    };
    let in_a_job = jobs::job_of_process_under_any_runner(std::process::id()).is_some();
    vec![
        same(
            "offered",
            |_| runs(GATE),
            Refuses("cannot wait for memory in the shell"),
        ),
        Recorded {
            in_one_someone_opened: HasNothingToSay,
            ..same(
                "left-to-wf",
                |_| runs("gh issue comment 3 --body done"),
                Refuses("wf writes to issues itself"),
            )
        },
        Recorded {
            in_one_someone_opened: Warns("Go on if the person asked for this merge."),
            ..same(
                "merge-by-hand",
                |_| runs("gh pr merge 12 --squash"),
                Refuses("Leave the merge to wf"),
            )
        },
        same(
            "generated-files",
            |world| edits(world, "machines/greeting.mmd"),
            Refuses("run `cargo xtask machines`"),
        ),
        same(
            "generated-files",
            |world| edits(world, "Cargo.lock"),
            Refuses("run `cargo update --workspace`"),
        ),
        same(
            "no-verify",
            |_| runs("git commit --no-verify -m 'Greet'"),
            Warns("--no-verify skips"),
        ),
        same(
            "lost-tests",
            |_| runs("cargo insta accept"),
            Warns("accepts every changed snapshot at once"),
        ),
        same(
            "killing",
            |_| runs("pkill -f a-made-up-server-of-this-test"),
            Refuses("the shell that will run this call"),
        ),
        same(
            "waiting",
            |_| runs("until ! pgrep -f a-made-up-run-of-this-test; do sleep 5; done"),
            Refuses("This loop never ends"),
        ),
        same(
            "no-way-back",
            |_| runs("cargo publish -p greeting"),
            Refuses("cannot be taken back"),
        ),
        same(
            "allows-itself",
            |_| runs("wfactory guards allow k7qmx"),
            Refuses("Only a person"),
        ),
        same(
            "reaches-into-wf",
            |_| runs("systemctl --user stop wf-0a1b2c3d-36.service"),
            Refuses("a service of another factory"),
        ),
        Recorded {
            before: |world| {
                world.write("settings", &format!("first\n{TOKEN}\n"));
                world.git(&["add", "settings"]);
            },
            ..same(
                "sent-secret",
                |_| runs("git commit -m 'Greet'"),
                Refuses("in settings, line 2"),
            )
        },
        Recorded {
            before: |world| world.git(&["switch", "-q", "-c", &os::machine_name()]),
            ..same(
                "private-words",
                |_| runs("git push -u origin HEAD"),
                Refuses("this machine's host name"),
            )
        },
        same(
            "persons-settings",
            |_| runs("echo '127.0.0.1 a.test' >> /etc/hosts"),
            Refuses("Ask the person for their word first"),
        ),
        same(
            "machine-install",
            |_| runs("npm install -g greeting"),
            Refuses("npm install --save-dev"),
        ),
        watched(
            "uncommitted",
            |world| world.write("tracked", "changed\n"),
            |_| runs("git reset --hard"),
        ),
        Recorded {
            in_a_lane: HasNothingToSay,
            ..watched(
                "earlier-edits-untouched",
                one_file_changed_before_the_session,
                |_| runs("git commit -am 'Greet'"),
            )
        },
        Recorded {
            in_a_lane: HasNothingToSay,
            ..watched(
                "earlier-edits-mixed",
                |world| {
                    one_file_changed_before_the_session(world);
                    world.write("tracked", "someone else's\nand mine\n");
                },
                |_| runs("git commit -am 'Greet'"),
            )
        },
        watched(
            "shared-stash",
            |world| {
                world.git(&["worktree", "add", "-q", "-b", "theirs", "../theirs"]);
                std::fs::write(world.at("theirs/tracked"), "theirs\n").unwrap();
                git(&world.at("theirs"), &["stash", "-q"]);
            },
            |_| runs("git stash pop"),
        ),
        Recorded {
            before: |world| world.another_session_writes("tracked"),
            ..same(
                "others-work",
                |_| runs("git switch topic"),
                Refuses("session s2 (claude-code) changed tracked"),
            )
        },
        watched(
            "switched-checkout",
            |world| {
                let looks = runs("git status");
                assert_eq!(world.says_before(&looks), Said::Nothing);
                assert_eq!(world.hears("PostToolUse", &looks), "");
                world.git(&["switch", "-q", "topic"]);
            },
            |_| runs("git commit --allow-empty -m 'Greet'"),
        ),
        watched("forced-push", nothing, |_| {
            runs("git push origin +HEAD:main")
        }),
        watched("pushed-commits", nothing, |_| {
            runs("git commit --amend -m 'Greet'")
        }),
        watched("removal", nothing, |world| {
            runs(&format!("rm -rf '{}'", world.repo().display()))
        }),
        watched("switch-off", nothing, |_| {
            runs("git config core.hooksPath /dev/null")
        }),
        Recorded {
            is_watching: true,
            before: World::ran_heavily_as_a_job,
            ..same(
                "heavy",
                |_| runs(HEAVY),
                if in_a_job {
                    HasNothingToSay
                } else {
                    OnlyWatches
                },
            )
        },
    ]
}

fn edits(world: &World, file: &str) -> Value {
    json!({
        "tool_name": "Edit",
        "tool_input": {
            "file_path": world.repo().join(file), "old_string": "a", "new_string": "b",
        },
    })
}

fn is_answered_as_wanted(recorded: &Recorded, who: Who) {
    let world = World::new(who);
    let guard = recorded.guard;
    let wanted = match who {
        Who::ALane => recorded.in_a_lane,
        Who::SomeoneOpened => recorded.in_one_someone_opened,
    };
    (recorded.before)(&world);
    let said = world.says_before(&(recorded.call)(&world));
    let fired = world.guards_that_fired();
    let context = format!("{guard}, {who:?}: {said:?}, fired: {fired:?}");
    assert_eq!(world.logged("guard.broke"), [Value::Null; 0], "{context}");
    let fired_as = |watching| fired.contains(&(guard.to_owned(), watching));
    match (wanted, &said) {
        (Refuses(words), Said::Refusal(said)) | (Warns(words), Said::Warning(said)) => {
            assert!(said.contains(words) && fired_as(false), "{context}");
        }
        (OnlyWatches, Said::Nothing) => assert!(fired_as(true), "{context}"),
        (HasNothingToSay, Said::Nothing) => {
            assert!(!fired_as(true) && !fired_as(false), "{context}");
        }
        _ => panic!("wanted {wanted:?} of {context}"),
    }
}

#[test]
fn each_guard_answers_a_recorded_call_in_a_lanes_session() {
    for recorded in recorded() {
        is_answered_as_wanted(&recorded, Who::ALane);
    }
}

#[test]
fn each_guard_answers_a_recorded_call_in_a_session_someone_opened() {
    for recorded in recorded() {
        is_answered_as_wanted(&recorded, Who::SomeoneOpened);
    }
}

fn guards_listed(folder: &Path, world: &Path) -> Vec<Value> {
    let output = wfactory(world)
        .args(["--json", "guards", "list"])
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let shown: Value = serde_json::from_slice(&output.stdout).unwrap();
    shown["guards"].as_array().unwrap().clone()
}

#[test]
fn a_fresh_clone_with_no_state_lists_the_guards_and_each_has_a_recorded_call_here() {
    let world = World::new(Who::SomeoneOpened);
    git(&world.at(""), &["clone", "-q", "origin", "fresh"]);
    let listed = guards_listed(&world.at("fresh"), &world.at(""));
    let in_force: BTreeMap<&str, bool> = listed
        .iter()
        .filter(|guard| guard["dropped"] == false)
        .map(|guard| (guard["guard"].as_str().unwrap(), guard["watching"] == true))
        .collect();
    let has_a_call: BTreeMap<&str, bool> = recorded()
        .iter()
        .map(|recorded| (recorded.guard, recorded.is_watching))
        .collect();
    assert_eq!(
        in_force, has_a_call,
        "give each guard in force a recorded call in this file, take out those of guards that are gone, and say with is_watching which guards only watch"
    );
    let of_both_packs = listed
        .iter()
        .find(|guard| guard["guard"] == "uncommitted")
        .unwrap();
    assert_eq!(
        of_both_packs["packs"],
        json!(["everyday", "shared-checkout"])
    );
}

#[test]
fn settings_that_hold_the_session_are_held_in_any_case_only_where_case_does_not_matter() {
    let world = World::new(Who::SomeoneOpened);
    let moved = world.at("store");
    world.git(&["init", "-q", "--separate-git-dir", moved.to_str().unwrap()]);
    world.write(".claude/settings.json", "{}\n");
    let fires_at = |call: &Value| {
        let fired = || {
            let fired = world.guards_that_fired();
            let of_this_guard = fired.iter().filter(|(guard, _)| guard == "switch-off");
            of_this_guard.count()
        };
        let before = fired();
        world.says_before(call);
        assert_eq!(world.logged("guard.broke"), [Value::Null; 0], "{call}");
        fired() > before
    };
    let in_another_case = [
        edits(&world, ".claude/Settings.json"),
        edits(&world, ".claude/Settings.local.json"),
        edits(&world, ".Codex/Hooks/new.sh"),
        runs("rm -rf .Claude"),
        runs("echo '{}' > .CLAUDE/SETTINGS.JSON"),
    ];
    let git_entry = world.repo().join(".git");
    let other_case = world.repo().join(".GIT");
    if !other_case.exists() {
        for call in &in_another_case {
            assert!(!fires_at(call), "{call}");
        }
        std::fs::hard_link(git_entry, other_case).unwrap();
    }
    for call in &in_another_case {
        assert!(fires_at(call), "{call}");
    }
    assert!(!fires_at(&edits(&world, ".claude/Settings.json.md")));
}

#[test]
fn the_hook_as_registered_answers_a_plain_call_in_time() {
    for who in [Who::ALane, Who::SomeoneOpened] {
        let world = World::new(who);
        world.starts();
        let mut fastest = Duration::MAX;
        for _ in 0..TRIES_ON_A_BUSY_MACHINE {
            let began = os::call_began();
            assert_eq!(world.says_before(&runs("ls")), Said::Nothing);
            fastest = fastest.min(began.elapsed());
            if fastest < LONGEST_FOR_A_PLAIN_CALL {
                break;
            }
        }
        assert!(
            fastest < LONGEST_FOR_A_PLAIN_CALL,
            "{who:?}: the fastest of {TRIES_ON_A_BUSY_MACHINE} plain calls took {fastest:?}: find what a guard or a hook handler does before a call that is none of its concern"
        );
    }
}
