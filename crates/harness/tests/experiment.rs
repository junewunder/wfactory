#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const NEW: [&str; 8] = [
    "experiment",
    "new",
    "--name",
    "Made-up reminder",
    "--question",
    "Does a made-up reminder help?",
    "--goal",
    "#12",
];

const CONCLUSION: &str = r#"outcome = "refuted"
learned = ["it did not help", "it was read"]
uncertain = "whether two help"
next = "try two"
"#;

struct Checkout {
    dir: tempfile::TempDir,
    main: PathBuf,
    second: PathBuf,
    state_dir: PathBuf,
}

fn git(at: &Path, args: &[&str]) {
    let ran = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(at)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
}

impl Checkout {
    fn new() -> Checkout {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        let second = dir.path().join("second");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "seed"]);
        git(&main, &["worktree", "add", "-q", second.to_str().unwrap()]);
        Checkout {
            state_dir: main.join(".wf"),
            dir,
            main,
            second,
        }
    }

    fn command(&self, at: &Path, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_wfactory"), self.dir.path());
        command
            .args(args)
            .current_dir(at)
            .env("WF_STATE_DIR", &self.state_dir)
            .env_remove("WFACTORY_CODEX_MODEL")
            .env_remove("WFACTORY_CODEX_SHARE")
            .env_remove("WFACTORY_CODEX_REVIEWS")
            .env_remove("WFACTORY_CLAUDE_EFFORT")
            .env_remove("WFACTORY_CODEX_EFFORT")
            .env_remove("WFACTORY_RED_BASE")
            .env_remove("WFACTORY_CHOSEN_TESTS")
            .env_remove("WFACTORY_SECOND_ARM")
            .env_remove("WFACTORY_SECOND_ARM_SHARE");
        command
    }

    fn runs(&self, at: &Path, args: &[&str]) -> Output {
        self.command(at, args).output().unwrap()
    }

    fn adds_trial(&self, at: &Path, trial: &Value) -> Output {
        let mut adding = self
            .command(at, &["--json", "experiment", "trial", "add"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = adding.stdin.take().unwrap();
        stdin.write_all(trial.to_string().as_bytes()).unwrap();
        drop(stdin);
        adding.wait_with_output().unwrap()
    }

    fn says(&self, at: &Path, args: &[&str]) -> String {
        let output = self.runs(at, args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn json(&self, at: &Path, args: &[&str]) -> Value {
        serde_json::from_str(&self.says(at, &[&["--json"], args].concat())).unwrap()
    }

    fn refuses(&self, args: &[&str]) -> String {
        let output = self.runs(&self.main, args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stderr).unwrap()
    }
}

#[test]
fn new_numbers_experiments_and_show_and_list_name_each_with_its_status_and_goal() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    let first = checkout.says(at, &NEW);
    assert!(first.contains("Made-up reminder (E-001)"), "{first}");
    let mut second = NEW;
    second[3] = "Made-up nudge";
    second[7] = "made/up#13";
    assert_eq!(checkout.json(at, &second)["title"], "Made-up nudge (E-002)");
    for id in ["E-001", "E-002"] {
        assert!(at.join(format!("experiments/{id}.toml")).is_file(), "{id}");
    }
    assert_eq!(
        checkout.says(at, &["experiment", "list"]),
        "Made-up reminder (E-001)  open  goal #12\nMade-up nudge (E-002)  open  goal made/up#13\n"
    );
    assert_eq!(
        checkout.says(at, &["experiment", "show", "E-001"]),
        "Made-up reminder (E-001)  open  goal #12\nquestion: Does a made-up reminder help?\n"
    );
    let listed = checkout.json(at, &["experiment", "list"]);
    let shown = checkout.json(at, &["experiment", "show", "E-002"]);
    assert_eq!(listed[1], shown);
    assert!(shown.get("session_budget").is_none());
    assert_eq!(shown["sessions_used"], 0);
    assert_eq!(shown["over_budget"], false);
    for (key, value) in [
        ("title", "Made-up nudge (E-002)"),
        ("id", "E-002"),
        ("status", "open"),
        ("goal", "made/up#13"),
    ] {
        assert_eq!(shown[key], value, "{key}");
    }
}

#[test]
fn show_prints_each_finding_on_a_line_and_the_keys_of_a_table_after_its_name() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    checkout.says(at, &NEW);
    let path = at.join("experiments/E-001.toml");
    let mut text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\"open\"", "\"closed\"");
    text.push_str(CONCLUSION);
    text.push_str("[arms]\nbaseline = \"plain\"\nchanged = \"reminded\"\nrepeats = 3\n");
    std::fs::write(path, text).unwrap();
    let shown = checkout.says(at, &["experiment", "show", "E-001"]);
    for line in [
        "learned: it did not help",
        "learned: it was read",
        "arms changed: reminded",
        "arms repeats: 3",
    ] {
        assert!(shown.lines().any(|found| found == line), "{line}: {shown}");
    }
}

#[test]
fn an_experiment_lives_in_the_work_tree_it_was_started_in_and_not_beside_the_shared_state() {
    let checkout = Checkout::new();
    let nested = checkout.second.join("nested");
    std::fs::create_dir(&nested).unwrap();
    checkout.says(&nested, &NEW);
    assert!(checkout.second.join("experiments/E-001.toml").is_file());
    assert!(!checkout.main.join("experiments").exists());
    let list = ["experiment", "list"];
    assert_eq!(checkout.json(&checkout.main, &list), Value::Array(vec![]));
    let there = checkout.json(&checkout.second, &list);
    assert_eq!(there[0]["title"], "Made-up reminder (E-001)");
}

#[test]
fn a_missing_flag_a_bad_goal_and_an_unknown_id_are_refused_naming_the_fix() {
    let checkout = Checkout::new();
    for flag in ["--name", "--question", "--goal"] {
        let at = NEW.iter().position(|arg| *arg == flag).unwrap();
        let without = [&NEW[..at], &NEW[at + 2..]].concat();
        let refused = checkout.refuses(&without);
        assert!(refused.contains(&format!("{flag} <")), "{refused}");
    }
    let mut vague = NEW;
    vague[7] = "ship faster";
    let refused = checkout.refuses(&vague);
    assert!(refused.contains("owner/repo#12"), "{refused}");
    let refused = checkout.refuses(&["experiment", "show", "E-009"]);
    assert!(refused.contains("experiment list shows"), "{refused}");
    assert!(!checkout.main.join("experiments").exists());
}

#[test]
fn a_record_with_an_unknown_key_is_refused_by_show_and_list_naming_the_file_and_the_key() {
    let checkout = Checkout::new();
    checkout.says(&checkout.main, &NEW);
    let path = checkout.main.join("experiments/E-001.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{text}stop_rul = \"soon\"\n")).unwrap();
    for args in [
        &["experiment", "list"][..],
        &["experiment", "show", "E-001"],
    ] {
        let refused = checkout.refuses(args);
        for part in ["E-001.toml", "`stop_rul`", "`stop_rule`", "respelling"] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }
}

const START: [&str; 11] = [
    "experiment",
    "start",
    "E-001",
    "--baseline",
    "no reminder",
    "--change",
    "one reminding sentence",
    "--session-budget",
    "12",
    "--stop-rule",
    "stop after two failures",
];

impl Checkout {
    fn transitions(&self) -> Vec<String> {
        self.json(&self.main, &["log", "--name", "transition"])
            .as_array()
            .unwrap()
            .iter()
            .map(|event| {
                ["machine", "id", "from", "event", "to"]
                    .map(|field| event["fields"][field].as_str().unwrap().to_owned())
                    .join(" ")
            })
            .collect()
    }
}

#[test]
fn a_start_with_fields_missing_names_each_flag_at_once_and_leaves_the_file_as_it_was() {
    let checkout = Checkout::new();
    checkout.says(&checkout.main, &NEW);
    let path = checkout.main.join("experiments/E-001.toml");
    let before = std::fs::read(&path).unwrap();
    let refuses = |args: &[&str], named: &[&str]| {
        let refused = checkout.refuses(args);
        for flag in [
            "--baseline",
            "--change",
            "--session-budget",
            "--stop-rule",
            "--case",
            "--baseline-arm",
            "--changed-arm",
            "--repeats",
        ] {
            assert_eq!(
                refused.contains(&format!("{flag} (")),
                named.contains(&flag),
                "{flag}: {refused}"
            );
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
    };
    refuses(
        &START[..3],
        &["--baseline", "--change", "--session-budget", "--stop-rule"],
    );
    refuses(&START[..7], &["--session-budget", "--stop-rule"]);
    refuses(
        &[&START[..7], &["--session-budget", "0"]].concat(),
        &["--session-budget", "--stop-rule"],
    );
    refuses(
        &[&START[..], &["--changed-arm", "reminded"]].concat(),
        &["--baseline-arm", "--repeats"],
    );
    assert_eq!(checkout.transitions(), Vec::<String>::new());
}

#[test]
fn a_complete_start_is_logged_once_and_a_running_or_closed_record_is_not_started() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    checkout.says(at, &NEW);
    let path = at.join("experiments/E-001.toml");
    let open = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{open}stop_rule = \"the file's own\"\n")).unwrap();
    let args = [
        &START[..9],
        &["--case", "first", "--case", "second"],
        &["--baseline-arm", "plain", "--changed-arm", "reminded"],
        &["--repeats", "3"],
    ]
    .concat();
    assert_eq!(
        checkout.says(at, &args),
        "Made-up reminder (E-001)  running  goal #12\n"
    );
    let shown = checkout.json(at, &["experiment", "show", "E-001"]);
    for (key, value) in [
        ("status", json!("running")),
        ("baseline", json!("no reminder")),
        ("change", json!("one reminding sentence")),
        ("session_budget", json!(12)),
        ("stop_rule", json!("the file's own")),
        ("cases", json!(["first", "second"])),
    ] {
        assert_eq!(shown[key], value, "{key}");
    }
    assert_eq!(shown["arms"]["baseline"], "plain");
    assert_eq!(shown["arms"]["changed"], "reminded");
    assert_eq!(shown["arms"]["repeats"], 3);

    let running = std::fs::read_to_string(&path).unwrap();
    let closed = running
        .replace("\"running\"", "\"closed\"")
        .replace("[arms]", &format!("{CONCLUSION}[arms]"));
    for (state, text) in [("running", running), ("closed", closed)] {
        std::fs::write(&path, &text).unwrap();
        for args in [&START[..3], &START[..]] {
            let refused = checkout.refuses(args);
            let says = format!("E-001: experiment: cannot start while {state}");
            assert!(refused.contains(&says), "{refused}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
    }
    assert_eq!(
        checkout.transitions(),
        ["experiment E-001 open start running"]
    );
}

#[test]
fn every_command_refuses_a_checkout_with_a_problem_in_any_record() {
    let checkout = Checkout::new();
    checkout.says(&checkout.main, &NEW);
    let first = checkout.main.join("experiments/E-001.toml");
    let text = std::fs::read_to_string(first).unwrap();
    let third = checkout.main.join("experiments/E-003.toml");
    std::fs::write(
        third,
        text.replace("E-001", "E-003").replace("reminder", "nudge"),
    )
    .unwrap();
    let mut other = NEW;
    other[3] = "Made-up sign";
    for args in [
        &["experiment", "list"][..],
        &["experiment", "show", "E-001"],
        &START,
        &other,
    ] {
        let refused = checkout.refuses(args);
        assert!(refused.contains("E-002.toml is missing"), "{refused}");
    }
    assert!(!checkout.main.join("experiments/E-004.toml").exists());
}

fn trial_record() -> Value {
    json!({
        "experiment": "E-001",
        "case": "made-up-case",
        "arm": {"name": "current", "fingerprint": "arm-print"},
        "repeat": 1,
        "worker": {"name": "made-up-worker"},
        "factory_build": "made-up-build",
        "sessions": ["one"],
        "started": "2026-01-01T10:00:00Z",
        "ended": "2026-01-01T10:30:00Z",
        "ending": {"how": "finished"},
        "verdict": {"is": "pass"},
        "evidence": "/made-up/evidence",
        "facts": {"reviews": 2},
    })
}

#[test]
fn show_and_list_count_distinct_sessions_and_mark_only_an_overrun() {
    let checkout = Checkout::new();
    let at = &checkout.second;
    checkout.says(at, &NEW);
    checkout.says(at, &START);
    let show = ["experiment", "show", "E-001"];
    let list = ["experiment", "list"];
    let mut trial = trial_record();
    for (repeat, ids, used) in [(1, 1..=9, 9), (2, 9..=12, 12), (3, 13..=13, 13)] {
        trial["repeat"] = json!(repeat);
        trial["sessions"] = json!(ids.map(|id| format!("session-{id}")).collect::<Vec<_>>());
        let added = checkout.adds_trial(at, &trial);
        assert!(
            added.status.success(),
            "keep trials even past the budget: {added:?}"
        );

        let shown = checkout.says(at, &show);
        let listed = checkout.says(at, &list);
        let count = format!("{used} of 12 sessions");
        assert!(
            shown.contains("stop rule: stop after two failures"),
            "{shown}"
        );
        for text in [&shown, &listed] {
            assert!(
                text.contains(&count),
                "show the distinct session count: {text}"
            );
            assert_eq!(text.contains("over budget"), used > 12, "{text}");
        }
        let shown = checkout.json(at, &show);
        let listed = checkout.json(at, &list);
        for record in [&shown, &listed[0]] {
            assert_eq!(record["sessions_used"], used, "{record}");
            assert_eq!(record["session_budget"], 12, "{record}");
            assert_eq!(record["over_budget"], used > 12, "{record}");
        }
    }
}

#[test]
fn a_trial_is_kept_beside_the_shared_state_and_leaves_the_checkout_clean() {
    let checkout = Checkout::new();
    let at = &checkout.second;
    checkout.says(at, &NEW);
    let mut trial = trial_record();
    let refuses = |trial: &Value, says: &str| {
        let output = checkout.adds_trial(at, trial);
        assert!(!output.status.success(), "{output:?}");
        let refused = String::from_utf8(output.stderr).unwrap();
        assert!(refused.contains(says), "{says}: {refused}");
    };
    refuses(&trial, "experiment start E-001");
    checkout.says(at, &START);
    git(at, &["add", "experiments"]);
    git(at, &["commit", "-q", "-m", "start"]);
    let mut unexplained = trial.clone();
    unexplained["verdict"] = json!({"is": "no_verdict"});
    refuses(&unexplained, "gives no reason");
    assert!(!checkout.state_dir.join("trials").exists());

    let output = checkout.adds_trial(at, &trial);
    assert!(output.status.success(), "{output:?}");
    let added: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(added["trial"], trial);
    let path = Path::new(added["path"].as_str().unwrap());
    assert!(path.starts_with(checkout.state_dir.join("trials/E-001")));
    let kept: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(kept, trial);
    refuses(&trial, "the next free repeat is 2");
    trial["repeat"] = json!(2);
    assert!(checkout.adds_trial(at, &trial).status.success());

    let status = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(at)
        .output()
        .unwrap();
    assert!(
        status.status.success() && status.stdout.is_empty(),
        "{status:?}"
    );
}

const TRIALS: [&str; 3] = ["experiment", "trials", "E-001"];

#[test]
fn trials_distinguishes_an_empty_experiment_from_an_unknown_one() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    let refused = checkout.refuses(&TRIALS);
    assert!(refused.contains("no experiment E-001"), "{refused}");
    assert!(refused.contains("experiment list shows"), "{refused}");
    checkout.says(at, &NEW);
    assert_eq!(
        checkout.says(at, &TRIALS),
        "Made-up reminder (E-001)\nno trials recorded\n"
    );
    assert_eq!(
        checkout.json(at, &TRIALS),
        json!({"title": "Made-up reminder (E-001)", "summary": [], "trials": []})
    );
    assert!(!checkout.state_dir.join("trials").exists());
}

#[test]
fn trials_counts_only_judged_runs_in_the_pass_rate_and_lists_every_record() {
    let checkout = Checkout::new();
    let at = &checkout.second;
    checkout.says(at, &NEW);
    checkout.says(at, &START);
    let fingerprint = "123456789abcdef";
    let mut details = Vec::new();
    for (arm, case, repeat, verdict) in [
        ("reminded", "first", 1, "fail"),
        ("plain", "first", 1, "pass"),
        ("plain", "first", 2, "fail"),
        ("plain", "second", 1, "no_verdict"),
        ("reminded", "second", 1, "pass"),
        ("plain", "second", 2, "no_verdict"),
        ("plain", "first", 3, "pass"),
    ] {
        let mut trial = trial_record();
        trial["arm"] = json!({"name": arm, "fingerprint": fingerprint});
        trial["case"] = json!(case);
        trial["repeat"] = json!(repeat);
        trial["sessions"] = json!(["one", "two"]);
        trial["verdict"] = json!({"is": verdict});
        if verdict == "no_verdict" {
            trial["verdict"]["reason"] = json!("check\nunavailable");
            trial["ending"] = json!({"how": "stopped", "why": "broken setup"});
            trial["sessions"] = json!([]);
        }
        let waited = arm == "reminded";
        if waited {
            trial["waited_for_room_ms"] = json!(240_000);
        }
        let added = checkout.adds_trial(at, &trial);
        assert!(added.status.success(), "{added:?}");
        trial["duration_ms"] = json!(1_800_000);
        trial["worked_ms"] = json!(if waited { 1_560_000 } else { 1_800_000 });
        details.push(trial);
    }
    checkout.says(at, &CLOSE);
    let said = checkout.says(at, &TRIALS);
    let lines: Vec<_> = said
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(lines.len(), 10 + details.len(), "{said}");
    assert_eq!(
        lines[..10],
        [
            "Made-up reminder (E-001)",
            "ARM CASE TRIALS VERDICTS",
            "plain [123456789abc] total 5 2 of 3 passed, 1 failed, 2 no verdict",
            "plain [123456789abc] first 3 2 of 3 passed, 1 failed, 0 no verdict",
            "plain [123456789abc] second 2 0 passed, 0 failed, 2 no verdict",
            "reminded [123456789abc] total 2 1 of 2 passed, 1 failed, 0 no verdict",
            "reminded [123456789abc] first 1 0 of 1 passed, 1 failed, 0 no verdict",
            "reminded [123456789abc] second 1 1 of 1 passed, 0 failed, 0 no verdict",
            "",
            "CASE ARM REPEAT VERDICT SESSIONS WORKED WAITED EVIDENCE",
        ]
    );
    assert_eq!(
        lines[10],
        "first reminded [123456789abc] 1 fail 2 (one, two) 26m 4m /made-up/evidence"
    );
    assert_eq!(
        lines[15],
        "second plain [123456789abc] 2 no verdict: check unavailable 0 30m unknown /made-up/evidence"
    );
    let shown = checkout.json(at, &TRIALS);
    assert_eq!(shown["title"], lines[0]);
    assert_eq!(shown["trials"], json!(details));
    let summary = shown["summary"].as_array().unwrap();
    assert_eq!(summary.len(), 6);
    assert_eq!(
        summary[0],
        json!({
            "arm": {"name": "plain", "fingerprint": fingerprint},
            "case": null, "trials": 5, "passes": 2, "fails": 1, "no_verdict": 2
        })
    );
    assert_eq!(summary[2]["case"], "second");
    assert_eq!(summary[2]["no_verdict"], 2);
}

#[test]
fn trials_distinguishes_old_arms_even_when_their_short_fingerprints_would_match() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    checkout.says(at, &NEW);
    checkout.says(at, &START);
    let folder = checkout.state_dir.join("trials/E-001");
    std::fs::create_dir_all(&folder).unwrap();
    let mut old = trial_record();
    old["arm"]["fingerprint"] = json!("123456789abc1000");
    let mut changed = old.clone();
    changed["arm"]["fingerprint"] = json!("123456789abc2000");
    changed["verdict"] = json!({"is": "fail"});
    let records = [
        (folder.join("old.json"), old),
        (folder.join("changed.json"), changed),
    ];
    for (path, record) in &records {
        std::fs::write(path, record.to_string()).unwrap();
    }
    let said = checkout.says(at, &TRIALS);
    for prefix in ["123456789abc1", "123456789abc2"] {
        assert_eq!(
            said.matches(&format!("current [{prefix}]")).count(),
            3,
            "{said}"
        );
    }
    let shown = checkout.json(at, &TRIALS);
    let summary = shown["summary"].as_array().unwrap();
    assert_eq!(summary.len(), 4);
    assert_eq!(summary[0]["passes"], 1);
    assert_eq!(summary[2]["fails"], 1);
    for ((path, record), total) in records.iter().zip(summary.iter().step_by(2)) {
        assert_eq!(total["arm"], record["arm"]);
        assert_eq!(total["trials"], 1);
        assert_eq!(std::fs::read_to_string(path).unwrap(), record.to_string());
    }
}

#[test]
fn a_renamed_experiment_is_found_by_its_first_name_and_that_name_is_not_given_again() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    checkout.says(at, &NEW);
    checkout.says(at, &["experiment", "rename", "E-001", "Made-up nudge"]);
    assert_eq!(
        checkout.says(at, &["experiment", "rename", "E-001", "Issue wording test"]),
        "Issue wording test (E-001)  open  goal #12\n"
    );
    let path = at.join("experiments/E-001.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    let shown = checkout.json(at, &["experiment", "show", "E-001"]);
    assert_eq!(
        shown["former_names"],
        json!(["Made-up reminder", "Made-up nudge"])
    );
    let find = ["experiment", "find", "made-up", "REMINDER"];
    assert_eq!(
        checkout.says(at, &find),
        "Issue wording test (E-001)  open  formerly: Made-up reminder\n"
    );
    let found = checkout.json(at, &find);
    assert_eq!(
        found[0]["matched"],
        json!({"in": "former_names", "text": "Made-up reminder"})
    );
    let refused = checkout.refuses(&NEW);
    assert!(
        refused.contains("Issue wording test (E-001) once had the name"),
        "{refused}"
    );

    let closed = text.replace("\"open\"", "\"closed\"");
    std::fs::write(&path, format!("{closed}{CONCLUSION}")).unwrap();
    assert_eq!(
        checkout.says(at, &["experiment", "find", "wording"]),
        "Issue wording test (E-001)  closed as refuted  name: Issue wording test\n"
    );
    assert_eq!(
        checkout.says(at, &["experiment", "find", "does"]),
        "Issue wording test (E-001)  closed as refuted  question: Does a made-up reminder help?\n"
    );
    let nothing = ["experiment", "find", "unheard-of"];
    let says = checkout.says(at, &nothing);
    assert!(says.contains("no experiment matches"), "{says}");
    assert_eq!(checkout.json(at, &nothing), json!([]));
    let renames = checkout.json(at, &["log", "--name", "experiment.renamed"]);
    assert_eq!(renames.as_array().unwrap().len(), 2);
}

#[test]
fn a_plan_of_an_experiment_started_without_arms_or_cases_does_not_say_to_edit_it_in_place() {
    let arms = [
        "--baseline-arm",
        "plain",
        "--changed-arm",
        "reminded",
        "--repeats",
        "2",
    ];
    for (design, says) in [(&[][..], "names no arms"), (&arms, "names no cases")] {
        let checkout = Checkout::new();
        let at = &checkout.main;
        checkout.says(at, &NEW);
        checkout.says(at, &[&START[..], design].concat());
        let refused = checkout.refuses(&["experiment", "plan", "E-001"]);
        for part in [
            says,
            "cannot be corrected in place",
            "close it with experiment close",
            "experiment new with --replaces E-001",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }
}

#[test]
fn a_plan_lists_the_trials_in_one_order_and_marks_those_that_have_a_record() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    checkout.says(at, &NEW);
    let plan = ["experiment", "plan", "E-001"];
    let refused = checkout.refuses(&plan);
    assert!(refused.contains("--baseline-arm"), "{refused}");
    let design = [
        &["--case", "first", "--case", "second"][..],
        &["--baseline-arm", "plain", "--changed-arm", "reminded"],
        &["--repeats", "2"],
    ]
    .concat();
    checkout.says(at, &[&START[..], &design].concat());

    let before = checkout.json(at, &plan);
    let trials = before["trials"].as_array().unwrap();
    assert_eq!(trials.len(), 8);
    assert!(trials.iter().all(|trial| trial["recorded"] == json!([])));

    let next = &trials[0];
    let mut trial = json!({
        "experiment": "E-001",
        "case": next["case"],
        "arm": {"name": next["arm"], "fingerprint": "old-print"},
        "repeat": next["repeat"],
        "worker": {"name": "made-up-worker"},
        "factory_build": "made-up-build",
        "sessions": [],
        "started": "2026-01-01T10:00:00Z",
        "ended": "2026-01-01T10:30:00Z",
        "ending": {"how": "finished"},
        "verdict": {"is": "fail"},
        "evidence": "/made-up/evidence",
    });
    let added = checkout.adds_trial(at, &trial);
    assert!(added.status.success(), "{added:?}");
    let added: Value = serde_json::from_slice(&added.stdout).unwrap();
    trial["arm"]["fingerprint"] = json!("new-print");
    trial["verdict"] = json!({"is": "pass"});
    let refused = checkout.adds_trial(at, &trial);
    assert!(!refused.status.success(), "{refused:?}");
    let kept_before_arms_were_fixed =
        Path::new(added["path"].as_str().unwrap()).with_file_name("ffffffff-older-build.json");
    std::fs::write(kept_before_arms_were_fixed, trial.to_string()).unwrap();

    let mut marked = before.clone();
    marked["trials"][0]["recorded"] = json!([
        {"fingerprint": "old-print", "verdict": {"is": "fail"}},
        {"fingerprint": "new-print", "verdict": {"is": "pass"}},
    ]);
    assert_eq!(checkout.json(at, &plan), marked);
    let said = checkout.says(at, &plan);
    let lines: Vec<&str> = said.lines().collect();
    assert_eq!(
        lines[0],
        "Made-up reminder (E-001)  8 trials, 1 with a record"
    );
    assert!(
        lines[1].starts_with("1. ")
            && lines[1].ends_with("  recorded: fail [old-print]; pass [new-print]"),
        "{said}"
    );
    assert!(
        lines[2..].iter().all(|line| !line.contains("recorded")),
        "{said}"
    );
}

const CLOSE: [&str; 13] = [
    "experiment",
    "close",
    "E-001",
    "--outcome",
    "refuted",
    "--learned",
    "it did not help",
    "--learned",
    "it was read",
    "--uncertain",
    "whether two help",
    "--next",
    "Do two reminders help?",
];

const REOPEN: [&str; 5] = [
    "experiment",
    "reopen",
    "E-001",
    "--evidence",
    "workers read it otherwise",
];

fn closing_as(outcome: &str) -> [&str; 13] {
    let mut close = CLOSE;
    close[4] = outcome;
    close
}

#[test]
fn a_close_names_every_missing_or_blank_flag_at_once_and_leaves_the_file_unchanged() {
    let checkout = Checkout::new();
    checkout.says(&checkout.main, &NEW);
    let path = checkout.main.join("experiments/E-001.toml");
    let before = std::fs::read(&path).unwrap();
    let mut blank_finding = CLOSE;
    blank_finding[8] = " ";
    for (args, named) in [
        (&CLOSE[..3], "--outcome, --learned, --uncertain, --next:"),
        (
            &[
                "experiment",
                "close",
                "E-001",
                "--outcome",
                "",
                "--learned",
                " ",
                "--next",
                "\n",
            ],
            "--outcome, --learned, --uncertain, --next:",
        ),
        (&blank_finding, "blank: --learned:"),
        (&CLOSE[..11], "blank: --next:"),
        (
            &closing_as("failed"),
            "supported, refuted, inconclusive, abandoned",
        ),
    ] {
        let refused = checkout.refuses(args);
        assert!(refused.contains(named), "{named}: {refused}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{args:?}");
    }
    let mut two_in_one = CLOSE;
    two_in_one[6] = "it did not help\nit was read";
    let refused = checkout.refuses(&two_in_one);
    assert!(refused.contains("a --learned of its own"), "{refused}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn a_refuted_experiment_shows_each_finding_the_uncertainty_and_the_next_question() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    checkout.says(at, &NEW);
    checkout.says(at, &CLOSE);
    assert_eq!(
        checkout.says(at, &["experiment", "show", "E-001"]),
        "Made-up reminder (E-001)  closed as refuted  goal #12\n\
         question: Does a made-up reminder help?\n\
         outcome: refuted\n\
         learned: it did not help\n\
         learned: it was read\n\
         uncertain: whether two help\n\
         next: Do two reminders help?\n\
         no trials recorded\n"
    );
    let path = at.join("experiments/E-001.toml");
    let before = std::fs::read(&path).unwrap();
    let mut blank = CLOSE;
    blank[12] = " ";
    for again in [
        &CLOSE[..3],
        &blank,
        &closing_as("failed"),
        &closing_as("supported"),
    ] {
        let refused = checkout.refuses(again);
        assert!(
            refused.contains("E-001: experiment: cannot close while closed"),
            "{again:?}: {refused}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}

#[test]
fn show_keeps_the_arm_totals_written_at_close_after_the_trials_are_gone() {
    let checkout = Checkout::new();
    let at = &checkout.second;
    checkout.says(at, &NEW);
    checkout.says(at, &START);
    for (arm, case, repeat, verdict, sessions) in [
        ("reminded", "first", 1, "fail", json!(["one"])),
        ("plain", "first", 1, "pass", json!(["one", "two"])),
        ("plain", "first", 2, "pass", json!(["three"])),
        ("plain", "second", 1, "no_verdict", json!(["two", "four"])),
    ] {
        let mut trial = trial_record();
        trial["arm"]["name"] = json!(arm);
        trial["case"] = json!(case);
        trial["repeat"] = json!(repeat);
        trial["verdict"] = json!({"is": verdict});
        if verdict == "no_verdict" {
            trial["verdict"]["reason"] = json!("check unavailable");
            trial["usage"] = json!({"input_tokens": 17});
        }
        trial["sessions"] = sessions;
        let added = checkout.adds_trial(at, &trial);
        assert!(added.status.success(), "{added:?}");
    }
    checkout.says(at, &CLOSE);
    let text = std::fs::read_to_string(at.join("experiments/E-001.toml")).unwrap();
    let record: Value = toml::from_str(&text).unwrap();
    let counts = json!([
        {"arm": "plain", "trials": 3, "passes": 2, "fails": 0, "no_verdict": 1, "sessions": 4},
        {"arm": "reminded", "trials": 1, "passes": 0, "fails": 1, "no_verdict": 0, "sessions": 1}
    ]);
    assert_eq!(
        record["trial_counts"], counts,
        "count shared sessions once per arm: {text}"
    );
    assert_eq!(
        record["sessions_used"], 4,
        "count shared sessions once across arms: {text}"
    );
    let show = ["experiment", "show", "E-001"];
    let shown = checkout.says(at, &show);
    assert!(
        shown.contains(
            "tokens reported: 17 in, unknown cached, unknown out\n3 of 4 trials reported no usage"
        ),
        "show the token totals saved at close: {shown}"
    );
    let table = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        table.contains(
            "ARM TRIALS PASSES FAILS NO VERDICT SESSIONS plain 3 2 0 1 4 reminded 1 0 1 0 1"
        ),
        "{shown}"
    );
    let trials = checkout.state_dir.join("trials");
    std::fs::write(trials.join("E-001/broken.json"), "{").unwrap();
    assert_eq!(checkout.says(at, &show), shown);
    std::fs::remove_dir_all(trials).unwrap();
    assert_eq!(checkout.says(at, &show), shown);
    let saved = checkout.json(at, &show);
    assert_eq!(saved["trial_counts"], counts);
    assert_eq!(
        saved["usage"],
        json!({"trials": 4, "trials_without_usage": 3, "input_tokens": 17})
    );
    assert_eq!(
        saved["sessions_used"], 4,
        "show the distinct count saved at close"
    );
    checkout.says(at, &REOPEN);
    let reopened = checkout.json(at, &show);
    assert!(reopened.get("trial_counts").is_none());
    let earlier = &reopened["earlier_closings"][0];
    assert_eq!(earlier["trial_counts"], counts);
    assert_eq!(earlier["usage"], saved["usage"]);
    assert_eq!(earlier["sessions_used"], 4);
}

#[test]
fn every_outcome_closes_an_open_or_running_experiment_the_same_way() {
    for from in ["open", "running"] {
        let mut endings = Vec::new();
        for outcome in experiments::Outcome::all() {
            let outcome = outcome.to_string();
            let checkout = Checkout::new();
            let at = &checkout.main;
            checkout.says(at, &NEW);
            if from == "running" {
                checkout.says(at, &START);
            }

            let closed = checkout.runs(at, &closing_as(&outcome));
            let said = String::from_utf8(closed.stdout).unwrap();
            let warned = String::from_utf8(closed.stderr).unwrap();
            let (_time, warned) = warned.split_once(' ').unwrap();
            let listed = checkout.says(at, &["experiment", "list"]);
            assert!(listed.contains(&format!("closed as {outcome}")), "{listed}");
            let mut shown = checkout.json(at, &["experiment", "show", "E-001"]);
            assert_eq!(shown["outcome"], outcome.as_str());
            shown["outcome"] = Value::Null;
            let logged = checkout.json(at, &["log", "--name", "transition"]);
            let closes: Vec<&Value> = logged
                .as_array()
                .unwrap()
                .iter()
                .filter(|logged| logged["fields"]["event"] == "close")
                .collect();
            let [transition] = closes.as_slice() else {
                panic!("one close is logged: {logged}");
            };
            endings.push((
                closed.status.code(),
                said.replace(&outcome, "OUTCOME"),
                warned.replace(&outcome, "OUTCOME"),
                shown,
                transition["level"].clone(),
                transition["fields"].clone(),
            ));
        }
        let first = &endings[0];
        assert_eq!(first.0, Some(0), "{first:?}");
        assert_eq!(first.5["from"], from, "{first:?}");
        assert_eq!(first.5["to"], "closed", "{first:?}");
        for ending in &endings {
            assert_eq!(ending, first);
        }
    }
}

#[test]
fn a_reopen_needs_evidence_and_a_closed_experiment_and_a_refused_one_writes_nothing() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    checkout.says(at, &NEW);
    let path = at.join("experiments/E-001.toml");
    let refuses = |args: &[&str], says: &str| {
        let before = std::fs::read(&path).unwrap();
        let refused = checkout.refuses(args);
        assert!(refused.contains(says), "{says}: {refused}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    };
    refuses(&REOPEN, "E-001: experiment: cannot reopen while open");
    checkout.says(at, &START);
    refuses(&REOPEN, "E-001: experiment: cannot reopen while running");
    checkout.says(at, &CLOSE);
    for args in [&REOPEN[..3], &[&REOPEN[..4], &[" \n"]].concat()] {
        refuses(args, "missing or blank: --evidence");
    }
}

#[test]
fn what_was_believed_before_each_reopen_is_still_shown_after_the_next_close() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    let show = ["experiment", "show", "E-001"];
    checkout.says(at, &NEW);
    checkout.says(at, &CLOSE);
    checkout.says(at, &REOPEN);
    let first = "earlier closing 1 outcome: refuted\n\
         earlier closing 1 learned: it did not help\n\
         earlier closing 1 learned: it was read\n\
         earlier closing 1 uncertain: whether two help\n\
         earlier closing 1 next: Do two reminders help?\n\
         earlier closing 1 reopening evidence: workers read it otherwise\n";
    let open = "Made-up reminder (E-001)  open  goal #12\n";
    let question = "question: Does a made-up reminder help?\n";
    assert_eq!(checkout.says(at, &["experiment", "list"]), open);
    assert_eq!(
        checkout.json(at, &["experiment", "list"])[0].get("outcome"),
        None
    );
    assert_eq!(checkout.says(at, &show), format!("{open}{question}{first}"));

    let mut second = closing_as("supported");
    second[6] = "it helped workers";
    checkout.says(at, &second);
    let shown = checkout.json(at, &show);
    assert_eq!(shown["outcome"], "supported");
    assert_eq!(
        shown["learned"],
        json!(["it helped workers", "it was read"])
    );
    assert_eq!(
        shown["earlier_closings"],
        json!([{
            "outcome": "refuted",
            "learned": ["it did not help", "it was read"],
            "uncertain": "whether two help",
            "next": "Do two reminders help?",
            "reopening_evidence": "workers read it otherwise",
        }])
    );
    experiments::Records::of_checkout(at).all().unwrap();

    let mut again = REOPEN;
    again[4] = "it wore off";
    checkout.says(at, &again);
    let said = checkout.says(at, &show);
    let both = format!("{open}{question}{first}earlier closing 2 outcome: supported\n");
    assert!(said.starts_with(&both), "{said}");
    assert!(
        said.ends_with("earlier closing 2 reopening evidence: it wore off\n"),
        "{said}"
    );
}

impl Checkout {
    fn starts_another(&self, name: &str, link: &[&str]) {
        let mut new = NEW;
        new[3] = name;
        self.says(&self.main, &[&new[..], link].concat());
    }

    fn files(&self) -> Vec<(PathBuf, String)> {
        let mut files: Vec<(PathBuf, String)> = std::fs::read_dir(self.main.join("experiments"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .map(|path| (path.clone(), std::fs::read_to_string(path).unwrap()))
            .collect();
        files.sort();
        files
    }

    fn refuses_unwritten(&self, args: &[&str], says: &[&str]) {
        let before = self.files();
        let refused = self.refuses(args);
        for part in says {
            assert!(refused.contains(part), "{part}: {refused}");
        }
        assert_eq!(self.files(), before);
    }
}

#[test]
fn show_prints_the_chain_from_the_first_ancestor_down_and_then_the_children() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    checkout.starts_another("One", &[]);
    checkout.starts_another("Two", &["--extends", "E-001"]);
    checkout.starts_another("Three", &["--contradicts", "E-002"]);
    checkout.starts_another("Four", &["--reproduces", "E-001"]);
    let question = "question: Does a made-up reminder help?\n";
    assert_eq!(
        checkout.says(at, &["experiment", "show", "E-003"]),
        format!(
            "Three (E-003)  open  goal #12\n{question}\
             chain: One (E-001)\n\
             chain: Two (E-002) extends One (E-001)\n\
             chain: Three (E-003) contradicts Two (E-002)\n"
        )
    );
    assert_eq!(
        checkout.says(at, &["experiment", "show", "E-001"]),
        format!(
            "One (E-001)  open  goal #12\n{question}\
             followed by: Two (E-002) extends One (E-001)\n\
             followed by: Four (E-004) reproduces One (E-001)\n"
        )
    );
    let middle = checkout.json(at, &["experiment", "show", "E-002"]);
    assert_eq!(
        middle["chain"],
        json!([
            {"id": "E-001", "title": "One (E-001)"},
            {"id": "E-002", "title": "Two (E-002)", "parent": {"id": "E-001", "relation": "extends"}},
        ])
    );
    assert_eq!(
        middle["children"],
        json!([
            {"id": "E-003", "title": "Three (E-003)", "parent": {"id": "E-002", "relation": "contradicts"}},
        ])
    );
}

#[test]
fn relate_changes_the_one_link_and_refuses_a_loop_naming_the_records_on_it() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    checkout.starts_another("One", &[]);
    checkout.starts_another("Two", &["--extends", "E-001"]);
    checkout.starts_another("Three", &[]);
    assert_eq!(
        checkout.says(
            at,
            &["experiment", "relate", "E-003", "--reproduces", "E-002"]
        ),
        "Three (E-003)  open  goal #12\n\
         chain: One (E-001)\n\
         chain: Two (E-002) extends One (E-001)\n\
         chain: Three (E-003) reproduces Two (E-002)\n"
    );
    for (args, says) in [
        (
            &["E-001", "--extends", "E-003"][..],
            "One (E-001) -> Three (E-003) -> Two (E-002) -> One (E-001)",
        ),
        (
            &["E-002", "--extends", "E-003"],
            "Two (E-002) -> Three (E-003) -> Two (E-002)",
        ),
        (
            &["E-001", "--replaces", "E-001"],
            "One (E-001) -> One (E-001)",
        ),
        (
            &["E-003", "--reproduces", "E-002"],
            "already reproduces E-002",
        ),
        (&["E-003", "--extends", "E-009"], "experiment list shows"),
        (&["E-009", "--extends", "E-001"], "experiment list shows"),
        (&["E-003"], "--extends"),
        (
            &["E-003", "--extends", "E-001", "--replaces", "E-002"],
            "cannot be used with",
        ),
    ] {
        checkout.refuses_unwritten(&[&["experiment", "relate"], args].concat(), &[says]);
    }
    checkout.says(at, &["experiment", "relate", "E-003", "--extends", "E-001"]);
    let logged = checkout.json(at, &["log", "--name", "experiment.related"]);
    assert_eq!(logged.as_array().unwrap().len(), 2, "{logged}");
}

#[test]
fn only_a_closed_experiment_is_replaced_and_only_once() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    checkout.starts_another("One", &[]);
    checkout.starts_another("Two", &[]);
    let new = [
        &["experiment", "new", "--name", "Three", "--question", "Why?"][..],
        &["--goal", "#12", "--replaces", "E-001"],
    ]
    .concat();
    let relate = ["experiment", "relate", "E-002", "--replaces", "E-001"];
    for args in [&new[..], &relate] {
        checkout.refuses_unwritten(args, &["One (E-001) is open", "experiment close E-001"]);
    }
    checkout.says(at, &CLOSE);
    checkout.says(at, &new);
    checkout.refuses_unwritten(&relate, &["Three (E-003) already replaces One (E-001)"]);
    let again = [&new[..3], &["Four"], &new[4..]].concat();
    checkout.refuses_unwritten(&again, &["Three (E-003) already replaces One (E-001)"]);
}

#[test]
fn a_replaced_experiment_names_its_replacement_from_the_new_records_file_alone() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    checkout.says(at, &NEW);
    checkout.says(at, &CLOSE);
    let before = checkout.files();
    std::fs::write(
        at.join("experiments/E-002.toml"),
        "id = \"E-002\"\nname = \"Made-up nudge\"\nstatus = \"open\"\ngoal = \"#12\"\n\
         question = \"Does a nudge help?\"\n[parent]\nid = \"E-001\"\nrelation = \"replaces\"\n",
    )
    .unwrap();
    let first_line =
        "Made-up reminder (E-001)  closed as refuted  goal #12  replaced by Made-up nudge (E-002)";
    for args in [
        &["experiment", "show", "E-001"][..],
        &["experiment", "list"],
    ] {
        let said = checkout.says(at, args);
        assert_eq!(said.lines().next(), Some(first_line), "{said}");
    }
    let by = json!({"id": "E-002", "title": "Made-up nudge (E-002)"});
    let shown = checkout.json(at, &["experiment", "show", "E-001"]);
    assert_eq!(shown["replaced_by"], by);
    let listed = checkout.json(at, &["experiment", "list"]);
    assert_eq!(listed[0]["replaced_by"], by);

    std::fs::remove_file(at.join("experiments/E-002.toml")).unwrap();
    checkout.starts_another("Made-up nudge", &["--replaces", "E-001"]);
    assert_eq!(checkout.files()[..1], before);
    let said = checkout.says(at, &["experiment", "show", "E-001"]);
    assert_eq!(said.lines().next(), Some(first_line), "{said}");
}

#[test]
fn a_comparison_prints_each_case_by_title_and_id_and_says_when_there_are_too_few() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    checkout.says(at, &NEW);
    std::fs::create_dir(at.join("cases")).unwrap();
    let flips = ["one", "two", "three", "four"];
    let mut design = vec!["--baseline-arm", "plain", "--changed-arm", "reminded"];
    design.extend(["--repeats", "2"]);
    for case in flips.iter().chain(&["noisy"]) {
        let base = "0".repeat(40);
        std::fs::write(
            at.join(format!("cases/{case}.toml")),
            format!(
                "title = \"Made-up {case}\"\nunit = \"o/r#1\"\ngoal = \"github:o/r#1\"\nattempt = 1\nbase = \"{base}\"\nsplit = \"development\"\n"
            ),
        )
        .unwrap();
        design.extend(["--case", case]);
    }
    checkout.says(at, &[&START[..], &design].concat());
    let adds = |case: &str, arm: &str, verdicts: [&str; 2]| {
        for (verdict, repeat) in verdicts.into_iter().zip(1..) {
            let added = checkout.adds_trial(
                at,
                &json!({
                    "experiment": "E-001",
                    "case": case,
                    "arm": {"name": arm, "fingerprint": "made-up-print"},
                    "repeat": repeat,
                    "worker": {"name": "made-up-worker"},
                    "factory_build": "made-up-build",
                    "sessions": [],
                    "started": "2026-01-01T10:00:00Z",
                    "ended": "2026-01-01T10:30:00Z",
                    "ending": {"how": "finished"},
                    "verdict": {"is": verdict},
                    "evidence": "/made-up/evidence",
                }),
            );
            assert!(added.status.success(), "{added:?}");
        }
    };
    for case in flips {
        adds(case, "plain", ["fail", "fail"]);
        adds(case, "reminded", ["pass", "pass"]);
    }
    adds("noisy", "plain", ["pass", "fail"]);

    let compare = ["experiment", "compare", "E-001"];
    let said = checkout.says(at, &compare);
    assert_eq!(
        said,
        "Made-up reminder (E-001)\n\
         both pass: 0\n\
         both fail: 0\n\
         flipped to pass: 4\n\
         \x20 Made-up one (one)  baseline: fail; fail  changed: pass; pass\n\
         \x20 Made-up two (two)  baseline: fail; fail  changed: pass; pass\n\
         \x20 Made-up three (three)  baseline: fail; fail  changed: pass; pass\n\
         \x20 Made-up four (four)  baseline: fail; fail  changed: pass; pass\n\
         flipped to fail: 0\n\
         no verdict: 0\n\
         noisy, counted nowhere:\n\
         \x20 Made-up noisy (noisy)  baseline: pass; fail  changed: missing; missing\n\
         too few cases to say: 4 clean, and it takes at least 5\n"
    );
    assert_eq!(checkout.says(at, &compare), said);
    let shown = checkout.json(at, &compare);
    assert_eq!(shown["cases"].as_array().unwrap().len(), 4);
    assert_eq!(shown["cases"][0]["answer"], "flipped_to_pass");
    assert_eq!(shown["counts"]["flipped_to_pass"], 4);
    assert_eq!(shown["noisy"][0]["title"], "Made-up noisy (noisy)");
    assert_eq!(
        shown["summary"],
        json!({"is": "too_few_cases", "clean": 4, "fewest": 5})
    );
}

#[test]
fn finding_refreshes_only_the_draft_in_the_shared_state_directory() {
    let checkout = Checkout::new();
    let at = &checkout.second;
    checkout.says(at, &NEW);
    let finding = ["experiment", "finding", "E-001"];
    let path = checkout.state_dir.join("findings/E-001.txt");
    let refused = checkout.runs(at, &finding);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8(refused.stderr)
            .unwrap()
            .contains("names no arms")
    );
    assert!(!path.exists());

    let design = [
        "--case",
        "made-up-case",
        "--baseline-arm",
        "current",
        "--changed-arm",
        "reminded",
        "--repeats",
        "1",
    ];
    checkout.says(at, &[&START[..], &design].concat());
    let record = at.join("experiments/E-001.toml");
    let before = std::fs::read(&record).unwrap();
    let mut trial = trial_record();
    assert!(checkout.adds_trial(at, &trial).status.success());
    let first = checkout.json(at, &finding);
    assert_eq!(first["counts"]["no_verdict"], 0);
    assert_eq!(first["too_easy"]["passed_every_time"], 1);
    assert_eq!(first["draft"], std::fs::read_to_string(&path).unwrap());

    trial["arm"]["name"] = json!("reminded");
    trial["verdict"] = json!({"is": "fail"});
    assert!(checkout.adds_trial(at, &trial).status.success());
    let shown = checkout.json(at, &finding);
    let draft = std::fs::read_to_string(&path).unwrap();
    assert_eq!(shown["path"], json!(path));
    assert_eq!(shown["draft"], draft);
    assert_eq!(shown["counts"]["no_verdict"], 0);
    assert_eq!(shown["counts"]["flipped_to_fail"], 1);
    assert_eq!(shown["recommendation"], "revise");
    assert!(draft.contains("The plan covered 1 case. Trials ran on 1."));
    assert!(draft.contains("Of 1 clean case, 0 improved and 1 worsened."));
    assert_eq!(
        checkout.says(at, &finding),
        format!("{draft}wrote {}\n", path.display())
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), draft);
    assert_eq!(std::fs::read(&record).unwrap(), before);
    assert_eq!(
        checkout.transitions(),
        ["experiment E-001 open start running"]
    );
}

#[test]
fn a_command_that_would_write_a_long_text_or_a_path_outside_the_repo_writes_nothing() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    let long = |count: usize| vec!["word"; count].join(" ");
    let refuses = |args: &[&str], says: &str| {
        let refused = checkout.refuses(args);
        for part in ["experiments/E-001.toml", says, "under the state directory"] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    };
    let question = long(61);
    for (question, says) in [
        (question.as_str(), "61 words in question, over the 60"),
        ("What is in ~/up.log?", "outside the repo in question"),
    ] {
        let mut new = NEW;
        new[5] = question;
        refuses(&new, says);
        assert!(!at.join("experiments").exists());
    }

    checkout.says(at, &NEW);
    let path = at.join("experiments/E-001.toml");
    let before = std::fs::read(&path).unwrap();
    let name = long(13);
    refuses(
        &["experiment", "rename", "E-001", &name],
        "13 words in name, over the 12",
    );
    let mut start = START;
    start[4] = "the log at /made/up.log";
    refuses(&start, "outside the repo in baseline");
    let finding = long(121);
    let mut close = closing_as("refuted").to_vec();
    close.extend(["--learned", &finding]);
    refuses(&close, "over the 120");
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(checkout.transitions(), Vec::<String>::new());
}

const ADOPT: [&str; 12] = [
    "experiment",
    "adopt",
    "--title",
    "Made-up reminder in the guidance",
    "--scope",
    "made-up.md=- Ask first = always.",
    "--replaces",
    "nothing: no line said it",
    "--evidence",
    "E-001",
    "--reopen-when",
    "a made-up model asks unprompted",
];

#[test]
fn an_adoption_of_a_closed_supported_experiment_is_written_listed_and_logged() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    let list = ["experiment", "adoptions"];
    assert_eq!(checkout.json(at, &list), json!([]));
    assert!(checkout.says(at, &list).contains("experiment adopt"));
    std::fs::write(at.join("made-up.md"), "- Ask first = always.\n").unwrap();
    checkout.says(at, &NEW);
    checkout.says(at, &closing_as("supported"));
    let experiment = std::fs::read(at.join("experiments/E-001.toml")).unwrap();

    let arms = ["--arm-before", "made-up-old", "--arm-after", "made-up-new"];
    let whole_file = ["--scope", "experiments/E-001.toml"];
    let written = checkout.says(at, &[&ADOPT[..], &whole_file, &arms].concat());
    assert!(
        written.contains("experiments/adoptions/A-001.toml"),
        "{written}"
    );
    assert_eq!(
        checkout.says(at, &list),
        "Made-up reminder in the guidance (A-001)
  scope: made-up.md  text: - Ask first = always.
  scope: experiments/E-001.toml
  evidence: Made-up reminder (E-001)  closed as supported
  look back: no experiment it rests on names a friction, so there is none to measure\n"
    );
    assert_eq!(
        checkout.json(at, &list),
        json!([{
            "id": "A-001",
            "title": "Made-up reminder in the guidance (A-001)",
            "replaces": "nothing: no line said it",
            "evidence": [{ "id": "E-001", "title": "Made-up reminder (E-001)" }],
            "reopen_when": "a made-up model asks unprompted",
            "scope": [
                { "path": "made-up.md", "text": "- Ask first = always." },
                { "path": "experiments/E-001.toml" },
            ],
            "default_arm": {
                "fingerprint_before": "made-up-old",
                "fingerprint_after": "made-up-new",
            },
            "look_backs": [],
        }])
    );
    assert_eq!(
        std::fs::read(at.join("experiments/E-001.toml")).unwrap(),
        experiment
    );
    let logged = checkout.json(at, &["log", "--name", "experiment.adopted"]);
    assert_eq!(logged.as_array().unwrap().len(), 1, "{logged}");
    assert_eq!(logged[0]["fields"]["id"], "A-001");
    assert_eq!(logged[0]["fields"]["evidence"], "E-001");
}

#[test]
fn an_adoption_is_due_once_its_evidence_is_contradicted_and_show_lists_what_rests_on_it() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    let list = ["experiment", "adoptions"];
    let due = ["experiment", "adoptions", "--due"];
    let show = ["experiment", "show", "E-001"];
    std::fs::write(at.join("made-up.md"), "- Ask first = always.\n").unwrap();
    checkout.starts_another("Made-up reminder", &[]);
    checkout.says(at, &closing_as("supported"));
    checkout.says(at, &ADOPT);
    checkout.starts_another("Made-up answer", &["--contradicts", "E-001"]);
    let mut other = ADOPT;
    other[3] = "Made-up second line";
    other[9] = "E-003";
    checkout.starts_another("Made-up aside", &[]);
    let mut close = closing_as("supported");
    close[2] = "E-003";
    checkout.says(at, &close);
    checkout.says(at, &other);

    let unmarked = checkout.says(at, &list);
    assert!(!unmarked.contains("due"), "{unmarked}");
    assert_eq!(
        checkout.says(at, &due),
        "no adoption in this checkout is due for review\n"
    );
    assert_eq!(checkout.json(at, &due), json!([]));
    let shown = checkout.says(at, &show);
    assert!(
        shown.ends_with("\nadoption: Made-up reminder in the guidance (A-001)\n"),
        "{shown}"
    );

    close[2] = "E-002";
    checkout.says(at, &close);
    let marked = "Made-up reminder in the guidance (A-001)  due for review
  scope: made-up.md  text: - Ask first = always.
  evidence: Made-up reminder (E-001)  closed as supported
  due: Made-up reminder (E-001) is contradicted by Made-up answer (E-002), which is closed as supported
  reopen when: a made-up model asks unprompted\n";
    let unmarked = "Made-up second line (A-002)
  scope: made-up.md  text: - Ask first = always.
  evidence: Made-up aside (E-003)  closed as supported\n";
    assert_eq!(checkout.says(at, &due), marked);
    assert_eq!(checkout.says(at, &list), format!("{marked}{unmarked}"));
    let reasons = json!([{
        "reason": "Made-up reminder (E-001) is contradicted by Made-up answer (E-002), which is closed as supported",
        "evidence": { "id": "E-001", "title": "Made-up reminder (E-001)" },
        "by": { "id": "E-002", "title": "Made-up answer (E-002)" },
    }]);
    let listed = checkout.json(at, &due);
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed[0]["due"], reasons);
    assert!(checkout.json(at, &list)[1].get("due").is_none());
    let shown = checkout.says(at, &show);
    assert!(
        shown.ends_with("\nadoption: Made-up reminder in the guidance (A-001)  due for review\n"),
        "{shown}"
    );
    assert_eq!(
        checkout.json(at, &show)["adoptions"],
        json!([{
            "id": "A-001",
            "title": "Made-up reminder in the guidance (A-001)",
            "due": reasons,
        }])
    );
    let contradicting = checkout.says(at, &["experiment", "show", "E-002"]);
    assert!(!contradicting.contains("adoption"), "{contradicting}");
}

#[test]
fn an_adoption_with_a_flag_missing_or_on_unsettled_evidence_is_refused_and_writes_nothing() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    std::fs::write(at.join("made-up.md"), "- Ask first = always.\n").unwrap();
    checkout.says(at, &NEW);
    let refuses = |args: &[&str], says: &str| {
        let refused = checkout.refuses(args);
        assert!(refused.contains(says), "{says}: {refused}");
        assert!(!at.join("experiments/adoptions").exists());
    };
    checkout.says(at, &START);
    refuses(&ADOPT, "Made-up reminder (E-001), which is running");
    checkout.says(at, &closing_as("inconclusive"));
    refuses(
        &ADOPT,
        "Made-up reminder (E-001), which is closed as inconclusive",
    );
    for flag in ["--title", "--scope", "--replaces", "--reopen-when"] {
        let at = ADOPT.iter().position(|arg| *arg == flag).unwrap();
        let without = [&ADOPT[..at], &ADOPT[at + 2..]].concat();
        refuses(&without, &format!("{flag} <"));
    }
    let one_arm = [&ADOPT[..], &["--arm-before", "made-up-old"]].concat();
    refuses(&one_arm, "--arm-after <");
    let grounds = ADOPT.iter().position(|arg| *arg == "--evidence").unwrap();
    let without = [&ADOPT[..grounds], &ADOPT[grounds + 2..]].concat();
    refuses(&without, "--evidence <ID>|--issue <ISSUE>");
    let on_an_issue = [&without[..], &["--issue", "#12"]].concat();
    refuses(&on_an_issue, "rests on an issue alone and has made-up.md");
    let misnamed = [&ADOPT[..], &["--rewords", "made-up.md=old..new"]].concat();
    refuses(&misnamed, "names no change to a pinned text");
}

#[test]
fn an_adoption_on_a_finding_that_was_too_easy_to_tell_is_refused_saying_why() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    std::fs::write(at.join("made-up.md"), "- Ask first = always.\n").unwrap();
    checkout.says(at, &NEW);
    let design = [
        &["--case", "made-up-case", "--repeats", "1"][..],
        &["--baseline-arm", "current", "--changed-arm", "reminded"],
    ]
    .concat();
    checkout.says(at, &[&START[..], &design].concat());
    let passed = trial_record();
    assert!(checkout.adds_trial(at, &passed).status.success());
    let refused = checkout.refuses(&closing_as("supported"));
    assert!(refused.contains("too easy to tell"), "{refused}");
    checkout.says(at, &closing_as("inconclusive"));
    let refused = checkout.refuses(&ADOPT);
    for part in [
        "Made-up reminder (E-001), which is closed as inconclusive (too easy to tell",
        "the baseline arm passed 1 every time",
    ] {
        assert!(refused.contains(part), "{part}: {refused}");
    }
    assert!(!at.join("experiments/adoptions").exists());
}

#[test]
fn a_new_record_and_the_help_both_say_how_to_choose_what_to_compare() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    checkout.says(at, &NEW);
    let path = at.join("experiments/E-001.toml");
    let written = std::fs::read_to_string(&path).unwrap();
    let help = checkout.says(at, &["experiment", "new", "--help"]);
    for line in experiments::GUIDANCE.lines() {
        assert!(
            written.contains(&format!("# {line}\n")),
            "{line}: {written}"
        );
        assert!(help.contains(line), "{line}: {help}");
    }
    checkout.says(at, &START);
    let started = std::fs::read_to_string(&path).unwrap();
    assert!(!started.contains("# First ask"), "{started}");
}

#[test]
fn a_change_to_agents_md_is_adopted_on_an_issue_and_retired_with_its_fingerprints() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    let agents = at.join("AGENTS.md");
    std::fs::write(&agents, "Be kind.\nAsk first.\n").unwrap();
    let adopt = [
        "experiment",
        "adopt",
        "--title",
        "Made-up line",
        "--scope",
        "AGENTS.md=Ask first.",
        "--replaces",
        "nothing",
        "--issue",
        "#12",
        "--reopen-when",
        "a made-up model asks unprompted",
        "--rewords",
        "agents-md=made-up-old..made-up-new",
    ];
    checkout.says(at, &adopt);
    let listed = checkout.says(at, &["experiment", "adoptions"]);
    let shown = "Made-up line (A-001)
  scope: AGENTS.md  text: Ask first.
  issue: #12
  rewords: agents-md=made-up-old..made-up-new\n";
    assert!(listed.starts_with(shown), "{listed}");
    let logged = checkout.json(at, &["log", "--name", "experiment.adopted"]);
    assert_eq!(logged[0]["fields"]["issue"], "#12");

    std::fs::write(&agents, "Be kind.\n").unwrap();
    let rewords = ["--rewords", "agents-md=made-up-new..made-up-old"];
    checkout.says(
        at,
        &[&RETIRE[..], &["--adoption", "A-001"], &rewords].concat(),
    );
    assert_eq!(
        checkout.json(at, &["experiment", "retirements"])[0]["rewords"],
        json!([{
            "text": "agents-md",
            "fingerprint_before": "made-up-new",
            "fingerprint_after": "made-up-old",
        }])
    );
}

const RETIRE: [&str; 8] = [
    "experiment",
    "retire",
    "--title",
    "Made-up reminder is not needed",
    "--observed",
    "forty made-up sessions asked unprompted",
    "--return-when",
    "a made-up session forgets to ask",
];

#[test]
fn a_retired_adoption_is_written_listed_with_its_retirement_and_logged() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    let list = ["experiment", "retirements"];
    assert_eq!(checkout.json(at, &list), json!([]));
    assert!(checkout.says(at, &list).contains("experiment retire"));
    std::fs::write(at.join("made-up.md"), "- Ask first = always.\n").unwrap();
    checkout.says(at, &NEW);
    checkout.says(at, &closing_as("supported"));
    checkout.says(at, &ADOPT);
    let retire = [&RETIRE[..], &["--adoption", "A-001", "--evidence", "E-001"]].concat();
    let refused = checkout.refuses(&retire);
    for part in ["wrote no retirement", "made-up.md still contains"] {
        assert!(refused.contains(part), "{part}: {refused}");
    }
    assert!(!at.join("experiments/retirements").exists());

    std::fs::write(at.join("made-up.md"), "").unwrap();
    let written = checkout.says(at, &retire);
    assert!(
        written.contains("experiments/retirements/R-001.toml"),
        "{written}"
    );
    assert_eq!(
        checkout.says(at, &list),
        "Made-up reminder is not needed (R-001)
  retires: Made-up reminder in the guidance (A-001)
  evidence: Made-up reminder (E-001)  closed as supported
  observed: forty made-up sessions asked unprompted
  returns when: a made-up session forgets to ask\n"
    );
    assert_eq!(
        checkout.json(at, &list),
        json!([{
            "id": "R-001",
            "title": "Made-up reminder is not needed (R-001)",
            "evidence": [{ "id": "E-001", "title": "Made-up reminder (E-001)" }],
            "observed": "forty made-up sessions asked unprompted",
            "return_when": "a made-up session forgets to ask",
            "retires": {
                "adoption": { "id": "A-001", "title": "Made-up reminder in the guidance (A-001)" },
            },
        }])
    );
    let adoptions = ["experiment", "adoptions"];
    let listed = checkout.says(at, &adoptions);
    assert_eq!(
        listed.lines().next().unwrap(),
        "Made-up reminder in the guidance (A-001)  retired by Made-up reminder is not needed (R-001)"
    );
    assert_eq!(
        checkout.json(at, &adoptions)[0]["retired_by"],
        json!({ "id": "R-001", "title": "Made-up reminder is not needed (R-001)" })
    );
    let logged = checkout.json(at, &["log", "--name", "experiment.retired"]);
    assert_eq!(logged.as_array().unwrap().len(), 1, "{logged}");
    for (field, value) in [
        ("id", "R-001"),
        ("evidence", "E-001"),
        ("adoption", "A-001"),
    ] {
        assert_eq!(logged[0]["fields"][field], value, "{logged}");
    }
}

#[test]
fn a_retirement_takes_one_target_some_evidence_and_a_condition_for_return() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    std::fs::write(at.join("made-up.md"), "- Ask first.\n").unwrap();
    let text = ["--path", "made-up.md", "--text", "- Ask first."];
    for (args, says) in [
        (RETIRE.to_vec(), "--path <"),
        ([&RETIRE[..], &text[2..]].concat(), "--path <"),
        (
            [&RETIRE[..], &text, &["--adoption", "A-001"]].concat(),
            "cannot be used with",
        ),
        ([&RETIRE[..4], &RETIRE[6..], &text].concat(), "--observed <"),
        ([&RETIRE[..6], &text].concat(), "--return-when <"),
        ([&RETIRE[..], &text].concat(), "still contains it"),
        ([&RETIRE[..], &text[..2]].concat(), "still exists"),
    ] {
        let refused = checkout.refuses(&args);
        assert!(refused.contains(says), "{says}: {refused}");
        assert!(!at.join("experiments").exists());
    }
    std::fs::write(at.join("made-up.md"), "").unwrap();
    checkout.says(at, &[&RETIRE[..], &text].concat());
    std::fs::remove_file(at.join("made-up.md")).unwrap();
    checkout.says(at, &[&RETIRE[..], &text[..2]].concat());
    let listed = checkout.says(at, &["experiment", "retirements"]);
    for part in [
        "Made-up reminder is not needed (R-001)\n  retires: made-up.md  text: - Ask first.\n",
        "Made-up reminder is not needed (R-002)\n  retires: made-up.md\n",
    ] {
        assert!(listed.contains(part), "{part}: {listed}");
    }
}
