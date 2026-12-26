#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;
use std::process::Command;

use support::{answers, succeeds, wfactory};
use wf::{ToolCall, Transcript, Value, json};

const NAME: &str = "machine-first";
const CUE: &str = "This assignment may add or change a component with states.";
const CAT: &str = "cat .wf-gathered/machine-first.md";

fn log(events: impl FnOnce()) -> tempfile::TempDir {
    let state = tempfile::tempdir().unwrap();
    let (layer, _guard) = logdb::open(&wf::log_path(state.path()), "fixture".into(), |error| {
        panic!("{error}")
    })
    .unwrap();
    test_log::captured_by(layer, events);
    state
}

fn offer(unit: i64, attempt: u32, guides: &str) {
    tracing::info!(name: "arm.given", unit, attempt, guides, "arm.given");
}

fn session(unit: i64, attempt: u32, job: i64, calls: &[(&str, &str)]) {
    let tools = calls
        .iter()
        .map(|&(name, input)| ToolCall {
            name: name.into(),
            input: input.into(),
            ..ToolCall::default()
        })
        .collect();
    lane::log_session_ended(&lane::SessionEnded {
        unit: wf::UnitId(unit),
        attempt,
        effect: job,
        job: wf::JobId(job),
        workspace: Path::new("/work"),
        submit_command: &[],
        said: &lane::Said::Silent,
        transcript: &Transcript {
            tools,
            ..Default::default()
        },
    });
}

fn deliver(session: &str) {
    tracing::info!(name: "guide.delivered", unit = 3, attempt = 1, session, guide = NAME, "guide.delivered");
}

fn used(state: &Path, args: &[&str]) -> Command {
    let mut command = wfactory(state);
    command
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("WF_STATE_DIR", state)
        .args(["guides", "used"])
        .args(args);
    command
}

fn guide(report: &Value) -> &Value {
    report["guides"]
        .as_array()
        .unwrap()
        .iter()
        .find(|guide| guide["name"] == NAME)
        .unwrap()
}

#[test]
fn each_attempt_counts_once_and_only_a_read_of_the_gathered_guide_opens_it() {
    let state = log(|| {
        offer(1, 1, NAME);
        offer(1, 1, NAME);
        session(
            1,
            1,
            10,
            &[(
                "Read",
                r#"{"file_path":"/work/.wf-gathered/machine-first.md"}"#,
            )],
        );
        offer(1, 2, "other,machine-first");
        session(
            1,
            2,
            11,
            &[(
                "Bash",
                "pwd && cat './.wf-gathered/machine-first.md' | head",
            )],
        );
        session(1, 2, 12, &[("Bash", CAT)]);
        offer(2, 1, NAME);
        session(
            2,
            1,
            13,
            &[
                ("Bash", "rg machine-first crates"),
                ("Bash", "echo .wf-gathered/machine-first.md"),
                ("Bash", "cat .wf-gathered/machine-first.md.bak"),
                (
                    "Read",
                    r#"{"file_path":"/elsewhere/.wf-gathered/machine-first.md"}"#,
                ),
            ],
        );
        tracing::debug!(
            name: "review.tool",
            unit = 2,
            attempt = 1,
            job = 15,
            n = 0,
            tool = "Bash",
            input = CAT,
            "review.tool"
        );
        offer(3, 1, "");
        session(3, 1, 14, &[("Bash", CAT)]);
        deliver("first");
        deliver("second");
    });
    let report = answers(used(state.path(), &["--since", "7d", "--json"]));
    assert_eq!(
        guide(&report),
        &json!({
            "name": NAME, "cue": CUE, "offered": 3, "opened": 2, "delivered": 2,
            "attempts": [
                {"unit": 1, "attempt": 1, "opened": true},
                {"unit": 1, "attempt": 2, "opened": true},
                {"unit": 2, "attempt": 1, "opened": false},
            ]
        })
    );
    let shown = String::from_utf8(succeeds(used(state.path(), &[])).stdout).unwrap();
    assert!(
        shown.contains(&format!(
            "{CUE} ({NAME})\n  3 offered, 2 opened, 2 delivered"
        )),
        "{shown}"
    );
    assert!(
        shown.contains("unit 2, attempt 1  no read logged"),
        "{shown}"
    );
}

#[test]
fn a_shell_script_opens_a_guide_only_when_a_command_reads_it() {
    let cases = [
        ("/usr/bin/zsh -lc 'cat .wf-gathered/machine-first.md'", true),
        (
            r#"bash -c "cat AGENTS.md && cat /work/.wf-gathered/machine-first.md | head""#,
            true,
        ),
        ("sh -c 'cat .wf-gathered/machine-first.md'", true),
        ("/usr/bin/zsh -lc 'rg machine-first crates'", false),
        (
            "sh -c 'echo done' 'cat .wf-gathered/machine-first.md'",
            false,
        ),
        ("other -c 'cat .wf-gathered/machine-first.md'", false),
    ];
    let state = log(|| {
        for (unit, (command, _)) in (1..).zip(cases) {
            offer(unit, 1, NAME);
            session(unit, 1, unit, &[("Bash", command)]);
        }
    });
    let report = answers(used(state.path(), &["--json"]));
    let row = guide(&report);
    for (index, (command, opened)) in cases.into_iter().enumerate() {
        assert_eq!(
            row["attempts"][index]["opened"], opened,
            "check the shell's script argument for a read of the gathered guide in {command}"
        );
    }
    assert_eq!(row["opened"], 3);
}

#[test]
fn the_hook_can_deliver_a_guide_without_an_offer() {
    let state = log(|| {
        offer(3, 1, "");
        deliver("first");
    });
    let report = answers(used(state.path(), &["--json"]));
    let row = guide(&report);
    assert_eq!(row["offered"], 0);
    assert_eq!(row["opened"], 0);
    assert_eq!(row["delivered"], 1);
}

#[test]
fn a_guide_without_an_offer_in_the_window_is_still_listed() {
    let state = log(|| {
        offer(1, 1, NAME);
        session(1, 1, 10, &[("Bash", CAT)]);
        deliver("first");
    });
    rusqlite::Connection::open(wf::log_path(state.path()))
        .unwrap()
        .execute(
            "UPDATE event SET at = 0 WHERE name IN ('arm.given', 'guide.delivered')",
            [],
        )
        .unwrap();
    let recent = answers(used(state.path(), &["--since", "2h", "--json"]));
    assert_eq!(
        guide(&recent),
        &json!({
            "name": NAME, "cue": CUE, "offered": 0, "opened": 0, "delivered": 0, "attempts": []
        })
    );
    let all = answers(used(state.path(), &["--json"]));
    assert_eq!(guide(&all)["opened"], 1);
    assert_eq!(guide(&all)["delivered"], 1);
}

#[test]
fn a_guide_only_the_log_names_is_shown_without_a_cue_and_from_any_folder() {
    let state = log(|| {
        offer(1, 1, "gone");
        deliver("first");
    });
    let mut elsewhere = used(state.path(), &["--json"]);
    elsewhere.current_dir(state.path());
    let report = answers(elsewhere);
    let rows = report["guides"].as_array().unwrap();
    let shown: Vec<_> = rows
        .iter()
        .map(|row| json!([row["name"], row["cue"], row["offered"], row["delivered"]]))
        .collect();
    assert_eq!(
        shown,
        [json!(["gone", null, 1, 0]), json!([NAME, null, 0, 1])]
    );
}

#[test]
fn this_repos_guides_are_listed_and_checked() {
    let state = tempfile::tempdir().unwrap();
    let asked = |args: &[&str]| {
        let mut command = wfactory(state.path());
        command
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .env("WF_STATE_DIR", state.path())
            .arg("guides")
            .args(args)
            .arg("--json");
        answers(command)
    };
    let listed = asked(&["list"]);
    let listed = listed["guides"].as_array().unwrap();
    let machine_first = listed
        .iter()
        .find(|guide| guide["file"] == "guides/machine-first.md")
        .unwrap();
    assert_eq!(machine_first["guide"]["cue"], CUE);
    let checked = asked(&["check", "--instructions"]);
    assert_eq!(checked["guides"], listed.len(), "{checked}");
}
