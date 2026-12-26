#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::process::Output;

use serde_json::json;
use support::runner::Runner;
use support::{World, answers, has_a_running_lane, hooked, logged};

const LIST: &str = "list.txt";
const BOTH: &str = "first\none\ntwo\n";
const SIDES: [&str; 3] = ["first\n", "first\none\n", "first\ntwo\n"];
const DIAGRAM: &str = "machines/lamp.mmd";
const NEW_DIAGRAM: &str = "machines/door.mmd";
const HOOK: &str = "crates/harness/hook.sh";
const MARK: &str = "WF_STARTED_OUTSIDE_A_UNIT";

fn git(world: &World, args: &[&str]) -> Output {
    std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(world.repo())
        .output()
        .unwrap()
}

struct Merging {
    world: World,
}

impl Merging {
    fn begun() -> Merging {
        Merging::begun_on(&[(LIST, SIDES)])
    }

    fn begun_on(files: &[(&str, [&str; 3])]) -> Merging {
        let world = World::new();
        let adds = |side: usize| {
            for (file, sides) in files {
                let path = world.repo().join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, sides[side]).unwrap();
            }
            git(&world, &["add", "."]);
            assert!(
                git(&world, &["commit", "-q", "-m", "side"])
                    .status
                    .success()
            );
        };
        adds(0);
        git(&world, &["branch", "lands-on-it"]);
        adds(1);
        git(&world, &["checkout", "-q", "--detach", "lands-on-it"]);
        adds(2);
        assert!(!git(&world, &["merge", "main"]).status.success());
        for (moment, script) in [
            (
                "settles",
                "printf 'first\\none\\ntwo\\n' > list.txt; git add list.txt",
            ),
            ("mends", "true"),
            ("reviews", "said=PASS"),
            ("compiles", "true"),
        ] {
            std::fs::write(world.at(moment), format!("{script}\n")).unwrap();
        }
        let at = |name: &str| world.at(name).display().to_string();
        world.installs(
            "claude",
            &format!(
                r#"said=settled
case "$*" in
  *'Review how one merge conflict was settled'*) role=review; . '{reviews}' ;;
  *--resume*) role=mend; . '{mends}' ;;
  *) role=settle; . '{settles}' ;;
esac
printf '%s %s\n' "$role" "${{{mark}-no mark}}" >> '{marks}'
printf '%s %s\n' "$role" "$(printf '%s' "$*" | tr '\n' ' ')" >> '{calls}'
printf '{{"result":"%s","session_id":"the-session"}}\n' "$said""#,
                reviews = at("reviews"),
                mends = at("mends"),
                settles = at("settles"),
                calls = at("sessions"),
                mark = MARK,
                marks = at("marks"),
            ),
        );
        world.installs(
            "cargo",
            &format!(
                "printf '%s\\n' \"$*\" >> '{}'\ncase \"$1\" in metadata) exit 0 ;; esac\n. '{}'",
                at("cargo-calls"),
                at("compiles")
            ),
        );
        Merging { world }
    }

    fn when_it(&self, moment: &str, script: &str) {
        std::fs::write(self.world.at(moment), format!("{script}\n")).unwrap();
    }

    fn ended(&self) -> (Option<i32>, String) {
        self.ended_with(&["settle-conflict"])
    }

    fn ended_with(&self, args: &[&str]) -> (Option<i32>, String) {
        let ran = self.world.usual(args).output().unwrap();
        let printed = String::from_utf8([ran.stdout, ran.stderr].concat()).unwrap();
        (ran.status.code(), printed)
    }

    fn is_settled(&self) {
        let (code, printed) = self.ended();
        assert_eq!(code, Some(0), "{printed}");
    }

    fn is_not_settled(&self) -> String {
        let (code, printed) = self.ended();
        assert_eq!(code, Some(lane::NOT_SETTLED_EXIT.into()), "{printed}");
        printed
    }

    fn cannot_run(&self) -> String {
        let (code, printed) = self.ended();
        assert!(
            code.is_some_and(|code| ![0, lane::NOT_SETTLED_EXIT.into()].contains(&code)),
            "{code:?}: {printed}"
        );
        printed
    }

    fn lines(&self, name: &str) -> Vec<String> {
        let kept = std::fs::read_to_string(self.world.at(name)).unwrap_or_default();
        kept.lines().map(String::from).collect()
    }

    fn sessions(&self) -> Vec<String> {
        let calls = self.lines("sessions");
        calls
            .iter()
            .map(|call| call.split_once(' ').unwrap().0.to_owned())
            .collect()
    }

    fn call_of(&self, role: &str) -> String {
        let calls = self.lines("sessions");
        calls
            .into_iter()
            .find(|call| call.starts_with(role))
            .unwrap_or_else(|| panic!("no {role} session"))
    }

    fn staged(&self) -> String {
        self.staged_of(LIST)
    }

    fn staged_of(&self, file: &str) -> String {
        let shown = git(&self.world, &["show", &format!(":{file}")]);
        String::from_utf8(shown.stdout).unwrap()
    }
}

#[test]
fn a_settled_conflict_is_left_staged_once_it_compiles_and_a_fresh_review_passes_it() {
    let merging = Merging::begun();
    merging.is_settled();
    assert_eq!(merging.staged(), BOTH);
    assert!(merging.world.repo().join(".git/MERGE_HEAD").exists());
    assert_eq!(merging.sessions(), ["settle", "review"]);
    let settles = merging.call_of("settle");
    assert!(settles.contains("- list.txt"), "{settles}");
    assert!(
        settles.contains("when --help, a name, an error message or a test says the same"),
        "A paragraph added to docs/harness.md must not come back through a conflict: {settles}"
    );
    assert!(settles.contains(r#""Bash(cargo:*)""#), "{settles}");
    let review = merging.call_of("review");
    assert!(!review.contains("--resume"), "{review}");
    assert!(review.contains("--permission-mode dontAsk"), "{review}");
    let cargo = merging.lines("cargo-calls");
    assert!(cargo.iter().any(|call| call.starts_with("check ")));
    assert!(cargo.iter().any(|call| call == "xtask lint"), "{cargo:?}");
}

#[test]
fn every_session_that_settles_is_marked_as_one_no_person_opened() {
    let merging = Merging::begun();
    merging.when_it("reviews", "said='list.txt lost one'");
    merging.when_it("mends", "echo more >> list.txt; git add list.txt");
    merging.is_not_settled();
    let marks = merging.lines("marks");
    assert_eq!(
        marks[..3],
        ["settle 1", "review 1", "mend 1"],
        "Set {MARK} on each session of settle-conflict, or it gets the guides of whoever runs the lander"
    );
}

#[test]
fn a_conflicted_diagram_is_settled_under_the_registered_guards_and_written_from_the_sources() {
    let hook = include_str!("../hook.sh");
    let merging = Merging::begun_on(&[(LIST, SIDES), (DIAGRAM, SIDES), (HOOK, [hook; 3])]);
    let repo = merging.world.repo();
    let is_refused = |call: serde_json::Value| {
        let mut input = json!({
            "session_id": "the-session", "cwd": repo, "hook_event_name": "PreToolUse",
        });
        let input_fields = input.as_object_mut().unwrap();
        input_fields.extend(call.as_object().unwrap().clone());
        let said = hooked(&repo, &merging.world.at("state"), None, &input).stdout;
        String::from_utf8(said).unwrap().contains(r#""deny""#)
    };
    assert!(is_refused(json!({
        "tool_name": "Edit",
        "tool_input": {"file_path": repo.join(DIAGRAM), "old_string": "one", "new_string": "two"},
    })));
    let calls = [
        String::from("printf 'first\\none\\ntwo\\n' > list.txt"),
        format!("git checkout --ours -- {DIAGRAM}"),
        format!("git add list.txt {DIAGRAM}"),
    ];
    for command in &calls {
        let call = json!({"tool_name": "Bash", "tool_input": {"command": command}});
        assert!(!is_refused(call), "{command}");
    }
    merging.when_it("settles", &calls.join("\n"));
    merging.when_it(
        "compiles",
        &format!(
            "[ \"$*\" != 'xtask machines' ] || {{ cp list.txt {DIAGRAM}; cp list.txt {NEW_DIAGRAM}; }}"
        ),
    );
    merging.is_settled();
    assert_eq!(merging.sessions(), ["settle", "review"]);
    for diagram in [DIAGRAM, NEW_DIAGRAM] {
        assert_eq!(merging.staged_of(diagram), BOTH, "{diagram}");
    }
    let settles = merging.call_of("settle");
    assert!(
        settles.contains("take either side whole with `git checkout --ours -- FILE`"),
        "tell the session what to do with a diagram it may not edit: {settles}"
    );
}

#[test]
fn diagrams_that_could_not_be_written_are_a_finding_though_the_merge_compiles() {
    let merging = Merging::begun();
    merging.when_it(
        "compiles",
        "[ \"$*\" != 'xtask machines' ] || { echo 'no list of machines' >&2; exit 1; }",
    );
    merging.is_not_settled();
    let mend = merging.call_of("mend");
    assert!(mend.contains("`cargo xtask machines` fails"), "{mend}");
    assert!(mend.contains("no list of machines"), "{mend}");
}

#[test]
fn a_merge_solved_as_before_is_compiled_and_linted_with_no_session() {
    let merging = Merging::begun();
    let solved_before = || merging.ended_with(&["settle-conflict", "--solved-before"]);
    let (code, printed) = solved_before();
    assert_eq!(code, Some(75), "{printed}");
    assert!(printed.contains("still unmerged: list.txt"), "{printed}");
    std::fs::write(merging.world.repo().join(LIST), BOTH).unwrap();
    git(&merging.world, &["add", LIST]);
    let (code, printed) = solved_before();
    assert_eq!(code, Some(0), "{printed}");
    let cargo = merging.lines("cargo-calls");
    assert!(cargo.iter().any(|call| call.starts_with("check ")));
    assert!(cargo.iter().any(|call| call == "xtask lint"), "{cargo:?}");
    merging.when_it("compiles", "echo 'missing field: two' >&2; exit 101");
    let (code, printed) = solved_before();
    assert_eq!(code, Some(lane::NOT_SETTLED_EXIT.into()), "{printed}");
    assert!(printed.contains("missing field: two"), "{printed}");
    assert_eq!(merging.sessions(), [""; 0]);
}

#[test]
fn what_does_not_compile_goes_back_to_the_same_session_and_is_judged_again() {
    let merging = Merging::begun();
    merging.when_it(
        "settles",
        "printf 'first\\none\\n' > list.txt; git add list.txt",
    );
    merging.when_it(
        "mends",
        "printf 'first\\none\\ntwo\\n' > list.txt; git add list.txt",
    );
    merging.when_it(
        "compiles",
        "grep -q two list.txt || { echo 'missing field: two' >&2; exit 101; }",
    );
    merging.is_settled();
    assert_eq!(merging.staged(), BOTH);
    assert_eq!(merging.sessions(), ["settle", "review", "mend", "review"]);
    let mend = merging.call_of("mend");
    assert!(mend.contains("--resume the-session"), "{mend}");
    assert!(mend.contains("missing field: two"), "{mend}");
}

#[test]
fn a_conflict_the_review_goes_on_refusing_fails_with_what_it_found() {
    let merging = Merging::begun();
    merging.when_it("reviews", "said='list.txt lost one'");
    merging.when_it("mends", "echo more >> list.txt; git add list.txt");
    let why = merging.is_not_settled();
    assert!(why.contains("still wrong after 2 mends"), "{why}");
    assert!(why.contains("list.txt lost one"), "{why}");
    let mends = merging.sessions();
    assert_eq!(mends.iter().filter(|role| *role == "mend").count(), 2);
}

const KEEPS_ONE: &str = "printf 'first\\none\\n' > list.txt; git add list.txt";

#[test]
fn the_review_of_a_settled_conflict_is_given_what_it_left_out_and_nothing_when_all_is_kept() {
    let merging = Merging::begun();
    merging.is_settled();
    let kept_both = merging.call_of("review");
    assert!(!kept_both.contains("Read this list first"), "{kept_both}");
    let merging = Merging::begun();
    merging.when_it("settles", KEEPS_ONE);
    merging.is_settled();
    let review = merging.call_of("review");
    let (_, list) = review.split_once("Read this list first").unwrap();
    assert!(list.contains("2: two"), "{list}");
    assert!(!list.contains("Not read"), "{list}");
}

#[test]
fn a_session_lists_what_its_merge_left_out_before_and_after_it_commits() {
    let merging = Merging::begun();
    let (code, printed) = merging.ended_with(&["left-out"]);
    assert_ne!(code, Some(0));
    assert!(printed.contains("still unmerged: list.txt"), "{printed}");
    std::fs::write(merging.world.repo().join(LIST), SIDES[1]).unwrap();
    let lists = |args: &[&str]| {
        let (code, printed) = merging.ended_with(args);
        assert_eq!(code, Some(0), "{printed}");
        let found: serde_json::Value = serde_json::from_str(&printed).unwrap();
        assert_eq!(found["lines"][0]["file"], LIST, "{found:#}");
        let line = &found["lines"][0]["lines"][0];
        assert_eq!(line["text"], "two", "{found:#}");
        assert_eq!(line["added_by"]["subject"], "side", "{found:#}");
    };
    lists(&["left-out", "--json"]);
    git(&merging.world, &["commit", "-q", "-a", "-m", "merge"]);
    lists(&["left-out", "--json"]);
    lists(&["left-out", "HEAD", "--json"]);
}

#[test]
fn a_session_gets_the_list_from_a_build_that_cannot_open_the_open_runs_database() {
    let merging = Merging::begun();
    std::fs::write(merging.world.repo().join(LIST), SIDES[1]).unwrap();
    let state = merging.world.at("state");
    has_a_running_lane(&state, jiff::Timestamp::UNIX_EPOCH);
    let database = rusqlite::Connection::open(state.join(wf::DATABASE_FILE)).unwrap();
    database.execute("UPDATE run SET build = NULL", []).unwrap();
    for version in [store::SCHEMA_VERSION - 1, store::SCHEMA_VERSION + 1] {
        database
            .pragma_update(None, "user_version", version)
            .unwrap();
        let (code, printed) = merging.ended_with(&["left-out"]);
        assert_eq!(code, Some(0), "{printed}");
        assert!(printed.contains("2: two"), "{printed}");
        assert!(
            printed.contains("settled by one of the factory's resolvers could not be told")
                && printed.contains(&format!("has schema version {version}")),
            "{printed}"
        );
        let kept: i64 = database
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(kept, version);
    }
}

#[test]
fn two_sides_that_contradict_each_other_fail_with_why_and_cost_no_review() {
    let merging = Merging::begun();
    merging.when_it(
        "settles",
        "said='I looked at both.\\n**CANNOT** one side deletes the list'",
    );
    let why = merging.is_not_settled();
    assert!(why.contains("one side deletes the list"), "{why}");
    assert_eq!(merging.sessions(), ["settle"]);
}

#[test]
fn a_directory_with_no_conflict_starts_no_session() {
    let merging = Merging::begun();
    git(&merging.world, &["merge", "--abort"]);
    let why = merging.cannot_run();
    assert!(why.contains("no file here is unmerged"), "{why}");
    assert_eq!(merging.sessions(), [""; 0]);
}

#[test]
fn a_session_that_staged_nothing_is_told_so_before_anything_is_judged() {
    let merging = Merging::begun();
    merging.when_it("settles", "true");
    merging.when_it(
        "mends",
        "printf 'first\\none\\ntwo\\n' > list.txt; git add list.txt",
    );
    merging.is_settled();
    assert_eq!(merging.staged(), BOTH);
    assert_eq!(merging.sessions(), ["settle", "mend", "review"]);
    let mend = merging.call_of("mend");
    assert!(mend.contains("Still unmerged"), "{mend}");
}

#[test]
fn a_session_that_changes_nothing_about_a_finding_is_not_judged_again() {
    let merging = Merging::begun();
    merging.when_it("compiles", "echo 'no such command' >&2; exit 101");
    merging.when_it("mends", "said='nothing in the merge does that'");
    let why = merging.is_not_settled();
    assert!(why.contains("nothing in the merge does that"), "{why}");
    assert_eq!(merging.sessions(), ["settle", "review", "mend"]);
}

#[test]
fn a_file_the_session_left_beside_the_merge_is_not_staged_with_it() {
    let merging = Merging::begun();
    merging.when_it(
        "settles",
        "printf 'first\\none\\ntwo\\n' > list.txt; git add list.txt; echo x > notes.txt",
    );
    merging.when_it("mends", "rm notes.txt");
    merging.is_settled();
    assert_eq!(merging.sessions(), ["settle", "mend", "review"]);
    let mend = merging.call_of("mend");
    assert!(mend.contains("notes.txt"), "{mend}");
}

#[test]
fn a_session_that_gives_no_answer_is_no_verdict_on_the_conflict() {
    let merging = Merging::begun();
    merging.when_it("settles", "echo 'please sign in' >&2; exit 1");
    let why = merging.cannot_run();
    assert!(why.contains("please sign in"), "{why}");
    merging.when_it("settles", "true");
    merging.world.installs(
        "claude",
        r#"echo '{"result":"usage limit reached","session_id":"x","is_error":true}'"#,
    );
    let why = merging.cannot_run();
    assert!(why.contains("usage limit reached"), "{why}");
}

#[test]
fn a_stack_lander_beside_an_unreadable_default_state_settles_with_the_state_it_was_given() {
    let merging = Merging::begun();
    let world = &merging.world;
    let branch = [tracker::BRANCH_PREFIX, "two"].concat();
    git(world, &["merge", "--abort"]);
    let pushed = format!("HEAD:refs/heads/{branch}");
    assert!(
        git(world, &["push", "-q", "origin", "main", &pushed])
            .status
            .success()
    );
    let head = git(world, &["rev-parse", "HEAD"]).stdout;
    let head = String::from_utf8(head).unwrap();
    let open = json!([{
        "number": 2,
        "url": "https://github.test/o/r/pull/2",
        "title": "two",
        "state": "OPEN",
        "isDraft": false,
        "isCrossRepository": false,
        "headRefName": branch,
        "headRefOid": head.trim(),
        "mergeable": "CONFLICTING",
        "statusCheckRollup": [{"__typename": "StatusContext", "context": "wfactory/xtask", "state": "SUCCESS"}],
        "reviews": [],
    }]);
    std::fs::write(world.at("open.json"), open.to_string()).unwrap();
    world.installs(
        "gh",
        &format!(
            r#"case "$1 $2" in 'pr list') cat '{}' ;; *) echo '[]' ;; esac"#,
            world.at("open.json").display()
        ),
    );
    let default_state = world.repo().join(".wf");
    std::fs::create_dir_all(&default_state).unwrap();
    std::fs::write(default_state.join(wf::DATABASE_FILE), "another run's").unwrap();
    let state = world.at("state");
    let given = |args: &[&str]| {
        let state = state.display().to_string();
        let mut command = world.usual(&[&["--state-dir", &state], args].concat());
        command.env_remove(lane::WF_STATE_DIR);
        command
    };
    assert!(
        !world
            .usual(&["status"])
            .env_remove(lane::WF_STATE_DIR)
            .output()
            .unwrap()
            .status
            .success()
    );
    let settle = [env!("CARGO_BIN_EXE_wfactory"), "settle-conflict"];
    let small = answers(given(
        &[&["--json", "job", "start", "--"], &settle[..]].concat(),
    ));
    let _ = given(&["job", "wait", &small["id"].to_string()]).output();
    let mut lander = Runner::starts(given(&["stack-lander", "--idle", "1s"]));
    let moved_to = |to: &str| {
        logged(&state, "conflict.moved")
            .iter()
            .any(|moved| moved["to"] == to)
    };
    lander.wait_until("a conflict was judged", || {
        moved_to("settled") || !logged(&state, "settle_command.moved").is_empty()
    });
    assert_eq!(
        logged(&state, "settle_command.moved"),
        Vec::<serde_json::Value>::new()
    );
    assert!(moved_to("settled"));
    lander.ends_when_told_to_stop();
}
