#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use jiff::{SignedDuration, Timestamp};
use support::{answers, git, make_an_empty_state, succeeds, wfactory};
use wf::{Value, json};

const LINT: &str = "cargo xtask lint";
const OPENED: [&str; 4] = ["friction", "offered", "--sessions", "opened"];
const DEFINED_IN: &str = "jobs.toml";
const LONG_AGO: i64 = 60;
const TOOLS: [&str; 3] = ["run_check", "start_job", "letter_at"];
const CHECKS: [&str; 2] = ["xtask_lint", "tests"];
const JOBS: [&str; 1] = ["clippy"];

#[allow(clippy::disallowed_methods)]
fn days_ago(days: i64) -> Timestamp {
    Timestamp::now() - SignedDuration::from_hours(24 * days)
}

fn uses(tool: &str, input: Value) -> Value {
    json!({"type": "tool_use", "id": "call", "name": tool, "input": input})
}

fn in_the_shell(command: &str) -> Value {
    uses("Bash", json!({"command": command}))
}

fn is_told_of(skills: &[&str], agents: &[&str]) -> Vec<Value> {
    vec![
        json!({"type": "skill_listing", "names": skills}),
        json!({"type": "agent_listing_delta", "addedTypes": agents}),
    ]
}

struct Checkout {
    dir: tempfile::TempDir,
    config: tempfile::TempDir,
}

struct Opens<'a> {
    session: &'a str,
    days_ago: i64,
    told_of: Vec<Value>,
    calls: Vec<Value>,
    typed: &'a str,
}

impl<'a> Opens<'a> {
    fn new(session: &'a str, days_ago: i64) -> Opens<'a> {
        Opens {
            session,
            days_ago,
            told_of: Vec::new(),
            calls: Vec::new(),
            typed: "Fix the login",
        }
    }
}

impl Checkout {
    fn new() -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
            config: tempfile::tempdir().unwrap(),
        };
        make_an_empty_state(&checkout.state());
        let root = checkout.root();
        git(&root, &["init", "-q", "-b", "main"]);
        let ignored = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.gitignore");
        std::fs::copy(ignored, root.join(".gitignore")).unwrap();
        checkout.adds(DEFINED_IN, "names = [\"clippy\"]\n", LONG_AGO);
        checkout
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn state(&self) -> PathBuf {
        self.dir.path().join(".wf")
    }

    fn adds(&self, file: &str, text: &str, days: i64) {
        let root = self.root();
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        git(&root, &["add", "--all"]);
        let mut commit = Command::new("git");
        commit
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(["commit", "-q", "-m", "add"])
            .env("GIT_COMMITTER_DATE", days_ago(days).to_string())
            .current_dir(&root);
        succeeds(commit);
    }

    fn adds_skill(&self, name: &str, days: i64) {
        self.adds(&format!(".claude/skills/{name}/SKILL.md"), "Do it.\n", days);
    }

    fn the_person_has_skill(&self, name: &str) {
        let folder = self.config.path().join("skills").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("SKILL.md"), "Do it.\n").unwrap();
    }

    fn transcripts(&self) -> PathBuf {
        self.config
            .path()
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(&self.root()))
    }

    fn writes(&self, file: &str, opens: &Opens<'_>, by_subagent: bool) {
        let path = self.transcripts().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let line = |n: usize, kind: &str, holds: (&str, Value)| {
            let mut line = json!({
                "type": kind, "uuid": format!("{file}-{n}"), "sessionId": opens.session,
                "entrypoint": "cli", "timestamp": days_ago(opens.days_ago).to_string(),
                "isSidechain": by_subagent, "cwd": self.root(),
            });
            line[holds.0] = holds.1;
            format!("{line}\n")
        };
        let mut text = line(0, "user", ("message", json!({"content": opens.typed})));
        for told in &opens.told_of {
            text.push_str(&line(1, "attachment", ("attachment", told.clone())));
        }
        for (n, call) in opens.calls.iter().enumerate() {
            let message = json!({"model": "a-model", "content": [call]});
            text.push_str(&line(2 + n, "assistant", ("message", message)));
        }
        std::fs::write(path, text).unwrap();
    }

    fn opens(&self, opens: &Opens<'_>) {
        self.writes(&format!("{}.jsonl", opens.session), opens, false);
    }

    fn a_subagent_of(&self, session: &str, days: i64, calls: Vec<Value>) {
        let subagent = Opens {
            calls,
            ..Opens::new(session, days)
        };
        let file = format!("{session}/subagents/agent-one.jsonl");
        self.writes(&file, &subagent, true);
    }

    fn logs(&self, write: impl FnOnce()) {
        let (layer, guard) = logdb::open(
            &wf::log_path(&self.state()),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        test_log::captured_by(layer, write);
        drop(guard);
    }

    fn is_known_as(&self, session: &str, process: i64) -> i64 {
        let store = rusqlite::Connection::open(self.state().join(wf::DATABASE_FILE)).unwrap();
        store
            .execute(
                "INSERT INTO opened_session (app, session, checkout, state, reached_by, started_at, seen_at, pid, process_started)
                 VALUES ('claude-code', ?1, '/w', 'open', 'both', 0, 0, ?2, 7)",
                rusqlite::params![session, process],
            )
            .unwrap();
        store.last_insert_rowid()
    }

    fn is_offered(&self, session: &str) {
        let opened_session = self.is_known_as(session, 7);
        self.logs(|| {
            tracing::info!(
                name: "mcp.owner_session_started",
                owner_session = session, opened_session, "mcp.owner_session_started"
            );
            tracing::info!(
                name: "tools.offered",
                owner_session = session, kind = "session",
                tools = %json!(TOOLS), checks = %json!(CHECKS), jobs = %json!(JOBS),
                "tools.offered"
            );
        });
    }

    fn run(&self, args: &[&str]) -> Command {
        let mut command = wfactory(self.dir.path());
        command
            .args(args)
            .current_dir(self.dir.path())
            .env(lane::CONFIG_DIR_VAR, self.config.path());
        command
    }

    fn offered(&self) -> Value {
        answers(self.run(&[&OPENED[..], &["--json"]].concat()))
    }

    fn says(&self) -> String {
        String::from_utf8(succeeds(self.run(&OPENED)).stdout).unwrap()
    }

    fn refuses(&self, args: &[&str]) -> String {
        let output = self.run(args).output().unwrap();
        assert!(!output.status.success(), "{output:?}");
        String::from_utf8(output.stderr).unwrap()
    }
}

fn piece(found: &Value, kind: &str, name: &str) -> Value {
    let pieces = found["pieces"].as_array().unwrap();
    pieces
        .iter()
        .find(|piece| piece["kind"] == kind && piece["name"] == name)
        .unwrap_or_else(|| panic!("no {kind} {name} in {found:#}"))
        .clone()
}

fn is_listed(found: &Value, name: &str) -> bool {
    let pieces = found["pieces"].as_array().unwrap();
    pieces.iter().any(|piece| piece["name"] == name)
}

fn counts(piece: &Value) -> Value {
    json!([
        piece["standing"],
        piece["sessions_that_had_it"],
        piece["sessions_that_used_it"],
        piece["sessions_by_hand"],
    ])
}

const TEN: [&str; 10] = ["s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9"];

fn ten_sessions(each: impl Fn(usize) -> Opens<'static>) -> Checkout {
    let checkout = Checkout::new();
    for (n, session) in TEN.iter().enumerate() {
        checkout.opens(&each(n));
        checkout.is_offered(session);
    }
    checkout
}

fn nine_of_ten_lint_in_the_shell() -> Checkout {
    ten_sessions(|n| Opens {
        calls: (n > 0).then(|| in_the_shell(LINT)).into_iter().collect(),
        ..Opens::new(TEN[n], 20)
    })
}

#[test]
fn a_check_nine_sessions_ran_in_the_shell_is_done_by_hand_and_one_nobody_needed_is_unused() {
    let checkout = nine_of_ten_lint_in_the_shell();
    let found = checkout.offered();
    let lint = piece(&found, "check", "xtask_lint");
    assert_eq!(counts(&lint), json!(["done_by_hand", 10, 0, 9]));
    assert_eq!(lint["retire"], Value::Null);
    let tests = piece(&found, "check", "tests");
    assert_eq!(counts(&tests), json!(["unused", 10, 0, 0]));
    let run_check = piece(&found, "tool", "run_check");
    assert_eq!(counts(&run_check), json!(["done_by_hand", 10, 0, 9]));
    let unused = checkout.says();
    let (table, unused) = unused.split_once("\nUnused (").unwrap();
    assert!(table.contains("done by hand"), "{table}");
    assert!(unused.contains("check tests: not used"), "{unused}");
    assert!(!unused.contains("xtask_lint"), "{unused}");
}

#[test]
fn an_unused_piece_comes_with_the_command_that_records_its_retirement_and_nothing_is_run() {
    let checkout = nine_of_ten_lint_in_the_shell();
    let clippy = piece(&checkout.offered(), "job", "clippy");
    assert_eq!(clippy["defined_in"], json!([DEFINED_IN]));
    let command = clippy["retire"].as_str().unwrap();
    assert!(checkout.says().contains(command), "{command}");
    assert!(!checkout.root().join("experiments").exists());

    let program = Path::new(env!("CARGO_BIN_EXE_wfactory")).parent().unwrap();
    let path = format!("{}:{}", program.display(), std::env::var("PATH").unwrap());
    let typed = || {
        let mut shell =
            support::in_the_shell_of(&checkout.root(), &checkout.state(), None, command);
        shell.env("PATH", &path);
        shell
    };
    let too_early = typed().output().unwrap();
    assert!(!too_early.status.success(), "{too_early:?}");
    std::fs::write(checkout.root().join(DEFINED_IN), "names = []\n").unwrap();
    succeeds(typed());
    let retired = answers(checkout.run(&["experiment", "retirements", "--json"]));
    assert_eq!(retired.as_array().unwrap().len(), 1, "{retired}");
    let observed = retired[0]["observed"].as_str().unwrap();
    assert!(observed.contains("10 sessions"), "{observed}");
}

#[test]
fn a_piece_added_yesterday_is_too_new_to_say_with_the_sessions_since() {
    let checkout = ten_sessions(|n| Opens {
        told_of: is_told_of(&["older", "newer"], &[]),
        ..Opens::new(TEN[n], if n < 8 { 20 } else { 0 })
    });
    checkout.adds_skill("older", LONG_AGO);
    checkout.adds_skill("newer", 1);
    let found = checkout.offered();
    let newer = piece(&found, "skill", "newer");
    assert_eq!(counts(&newer), json!(["too_new_to_say", 2, 0, null]));
    let older = piece(&found, "skill", "older");
    assert_eq!(counts(&older), json!(["unused", 10, 0, null]));
    let retire = older["retire"].as_str().unwrap();
    assert!(retire.contains("--path .claude/skills/older"), "{retire}");
    let words = checkout.says();
    assert!(
        words.contains("too new to say: 2 sessions had it since"),
        "{words}"
    );
}

#[test]
fn what_only_a_subagent_used_or_the_person_typed_counts_as_used() {
    let checkout = ten_sessions(|n| Opens {
        told_of: is_told_of(&["by-subagent", "typed", "idle"], &["finder", "sleeper"]),
        typed: if n == 3 {
            "<command-message>typed</command-message>\n<command-name>/typed</command-name>"
        } else {
            "Fix the login"
        },
        ..Opens::new(TEN[n], 20)
    });
    for skill in ["by-subagent", "typed", "idle"] {
        checkout.adds_skill(skill, LONG_AGO);
    }
    for (file, name) in [("a", "finder"), ("b", "sleeper")] {
        let text = format!("---\nname: {name}\n---\nLook.\n");
        checkout.adds(&format!(".claude/agents/{file}.md"), &text, LONG_AGO);
    }
    checkout.a_subagent_of(
        "s1",
        20,
        vec![
            uses("Skill", json!({"skill": "by-subagent"})),
            uses("Agent", json!({"subagent_type": "finder"})),
            uses("mcp__wf__run_check", json!({"check": "tests"})),
        ],
    );
    let found = checkout.offered();
    for (kind, name) in [
        ("skill", "by-subagent"),
        ("skill", "typed"),
        ("agent", "finder"),
        ("check", "tests"),
        ("tool", "run_check"),
    ] {
        let used = piece(&found, kind, name);
        assert_eq!(used["standing"], "used", "{used}");
        assert_eq!(used["sessions_that_used_it"], 1, "{used}");
        assert!(used["last_use"].is_string(), "{used}");
    }
    for (kind, name) in [("skill", "idle"), ("agent", "sleeper")] {
        assert_eq!(piece(&found, kind, name)["standing"], "unused");
    }
}

#[test]
fn a_skill_in_the_persons_own_folder_is_not_listed_as_this_repositorys() {
    let checkout = ten_sessions(|n| Opens {
        told_of: is_told_of(&["mine", "shared", "ours"], &[]),
        ..Opens::new(TEN[n], 20)
    });
    checkout.adds_skill("shared", LONG_AGO);
    checkout.adds_skill("ours", LONG_AGO);
    checkout.the_person_has_skill("mine");
    checkout.the_person_has_skill("shared");
    let found = checkout.offered();
    assert!(is_listed(&found, "ours"), "{found:#}");
    for skill in ["mine", "shared"] {
        assert!(!is_listed(&found, skill), "{found:#}");
    }
    assert_eq!(found["shadowed_by_the_persons_own"], json!(["shared"]));
}

#[test]
fn a_session_that_was_cleared_still_had_what_its_process_was_offered() {
    let checkout = nine_of_ten_lint_in_the_shell();
    checkout.opens(&Opens::new("cleared", 20));
    checkout.is_known_as("cleared", 7);
    checkout.opens(&Opens::new("elsewhere", 20));
    checkout.is_known_as("elsewhere", 8);
    let tests = piece(&checkout.offered(), "check", "tests");
    assert_eq!(counts(&tests), json!(["unused", 11, 0, 0]));
}

#[test]
fn a_session_from_before_checks_were_logged_had_those_a_lane_was_offered_by_then() {
    let checkout = Checkout::new();
    wf::add_unit(&checkout.state(), "Fix the login", "", "issue").unwrap();
    let ask =
        json!({"may_run": [{"name": "tests", "command": ["cargo", "test"]}], "may_start": []});
    support::session_began(&checkout.state(), 7, 1, &ask);
    checkout.opens(&Opens::new("s0", 20));
    let opened_session = checkout.is_known_as("s0", 7);
    checkout.logs(|| {
        tracing::info!(
            name: "mcp.owner_session_started",
            owner_session = "s0", opened_session, "mcp.owner_session_started"
        );
        tracing::info!(
            name: "tools.offered",
            owner_session = "s0", kind = "session", tools = %json!(TOOLS), "tools.offered"
        );
    });
    let found = checkout.offered();
    let tests = piece(&found, "check", "tests");
    assert_eq!(counts(&tests), json!(["too_few_sessions_to_say", 1, 0, 0]));
    let lint = piece(&found, "check", "xtask_lint");
    assert_eq!(counts(&lint), json!(["not_known_to_be_offered", 0, 0, 0]));
}

#[test]
fn a_session_with_a_line_that_cannot_be_read_is_not_judged() {
    let checkout = nine_of_ten_lint_in_the_shell();
    let path = checkout.transcripts().join("s0.jsonl");
    let whole = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{whole}{{\"type\": \"assist\n{whole}")).unwrap();
    let tests = piece(&checkout.offered(), "check", "tests");
    assert_eq!(counts(&tests), json!(["too_few_sessions_to_say", 9, 0, 0]));
}

#[test]
fn a_period_does_not_make_an_old_piece_look_new() {
    let checkout = Checkout::new();
    let told_of = || is_told_of(&["old", "new"], &[]);
    checkout.adds_skill("old", LONG_AGO);
    checkout.adds_skill("new", 1);
    checkout.opens(&Opens {
        told_of: told_of(),
        ..Opens::new("long-ago", 20)
    });
    for session in TEN {
        checkout.opens(&Opens {
            told_of: told_of(),
            ..Opens::new(session, 0)
        });
    }
    let of_a_week = checkout.run(&[&OPENED[..], &["--since", "7d", "--json"]].concat());
    let found = answers(of_a_week);
    let old = piece(&found, "skill", "old");
    assert_eq!(counts(&old), json!(["unused", 10, 0, null]));
    let retire = old["retire"].as_str().unwrap();
    let today = days_ago(0).strftime("%Y-%m-%d").to_string();
    assert!(retire.contains(&format!("from {today}")), "{retire}");
    let new = piece(&found, "skill", "new");
    assert_eq!(counts(&new), json!(["too_new_to_say", 10, 0, null]));
}

#[test]
fn a_call_of_a_lane_whose_input_the_log_cut_leaves_the_use_of_its_kind_unknown() {
    let checkout = ten_sessions(|n| Opens {
        told_of: is_told_of(&["ship"], &["finder"]),
        ..Opens::new(TEN[n], 20)
    });
    checkout.adds_skill("ship", LONG_AGO);
    checkout.adds(".claude/agents/finder.md", "Look.\n", LONG_AGO);
    let calls = |tools: &[(&str, &str)]| {
        checkout.logs(|| {
            for (tool, field) in tools {
                let whole = json!({"a": "x".repeat(lane::TOOL_INPUT_CHARS), *field: "one"});
                let input = &whole.to_string()[..lane::TOOL_INPUT_CHARS];
                tracing::debug!(
                    name: "session.tool",
                    unit = 1, attempt = 1, job = 1, n = 0, tool, input,
                    "session.tool"
                );
            }
        });
    };
    let used_in_lanes = || {
        let found = checkout.offered();
        [
            ("skill", "ship"),
            ("job", "clippy"),
            ("check", "tests"),
            ("agent", "finder"),
        ]
        .map(|(kind, name)| {
            let unused = piece(&found, kind, name);
            assert_eq!(unused["standing"], "unused", "{unused}");
            unused["sessions_of_lanes_that_used_it"].clone()
        })
    };
    calls(&[("Skill", "skill")]);
    assert_eq!(used_in_lanes(), [Value::Null, json!(0), json!(0), json!(0)]);
    calls(&[
        ("mcp__wf__start_job", "name"),
        ("mcp__wf__run_check", "check"),
        ("Agent", "subagent_type"),
    ]);
    assert_eq!(used_in_lanes(), [const { Value::Null }; 4]);
    let words = checkout.says();
    assert!(
        words.contains("whether a lane's session used it is not known"),
        "{words}"
    );
}

#[test]
fn a_period_shorter_than_the_days_a_verdict_needs_and_such_days_for_lanes_are_refused() {
    let checkout = Checkout::new();
    let short = checkout.refuses(&[&OPENED[..], &["--since", "2d"]].concat());
    assert!(short.contains("give a longer --since"), "{short}");
    let lanes = checkout.refuses(&["friction", "offered", "--min-days", "3"]);
    assert!(lanes.contains("add --sessions opened"), "{lanes}");
}

#[test]
fn without_a_choice_of_sessions_the_answer_is_the_one_for_lanes() {
    let checkout = nine_of_ten_lint_in_the_shell();
    let printed = |args: &[&str]| succeeds(checkout.run(args)).stdout;
    let lanes = ["friction", "offered", "--sessions", "lanes"];
    assert_eq!(printed(&lanes[..2]), printed(&lanes));
}
