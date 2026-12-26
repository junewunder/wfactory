#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use serde_json::{Value, json};
use support::trial_case::{
    CANNOT, Case, GREETS_THE_WORLD, PRINTS_NOTHING, bash_calls, logged, tool_calls,
};
use support::{EDITED, answers};

const FETCHED: &str = "https://github.com/o/r/pull/43.diff";
const LOOKS_UP_THE_ISSUE_AND_IS_REFUSED: &str = r#"if ! grep -q 'You are reviewing this work' "$WF_PROMPT_FILE"; then
wf=$(eval "set -- $WF_SUBMIT"; echo "$1")
asked='{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"github_read","arguments":{"kind":"issue","number":41}}}'
read=$(echo "$asked" | "$wf" mcp | sed -n 's/.*"content":\(\[.*\]\).*/\1/p')
viewed=$(gh issue view 41 2>&1) || true
cat <<CALLS
{"type":"assistant","message":{"content":[{"type":"tool_use","id":"a","name":"mcp__wf__github_read","input":{"kind":"issue","number":41}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a","is_error":true,"content":$read}]}}
{"type":"assistant","message":{"content":[{"type":"tool_use","id":"b","name":"Bash","input":{"command":"gh issue view 41"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b","is_error":true,"content":"Exit code 1\n$viewed"}]}}
CALLS
fi"#;

impl Case {
    fn claude_calls_then_works(&self, calls: &[(&str, Value)], work: &str) {
        let world = &self.github.world;
        world.worker_first(work);
        world.installs(
            "claude",
            &format!(
                "if ! grep -q 'You are reviewing this work' \"$WF_PROMPT_FILE\"; then\ncat <<CALLS\n{}\nCALLS\nfi\nexec '{}'",
                tool_calls(calls),
                world.at("bin/worker").display()
            ),
        );
    }

    fn records_under_claude(&self, repeat: &str) -> Value {
        let mut command = self.runs(&["--repeat", repeat]);
        command.env_remove("WFACTORY_TRIAL_WORKER");
        answers(command)["trial"].take()
    }
}

fn why_no_verdict(trial: &Value) -> &str {
    assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
    trial["verdict"]["reason"].as_str().unwrap()
}

#[test]
fn a_trial_whose_worker_fetched_from_github_has_no_verdict_and_keeps_the_sealed_checks() {
    let case = Case::new("development");
    let calls = [
        ("Bash", json!({"command": "git status"})),
        ("WebFetch", json!({"url": FETCHED, "prompt": "the fix"})),
        ("Bash", json!({"command": "gh issue view 42"})),
    ];
    for (repeat, work, sealed) in [("1", GREETS_THE_WORLD, "pass"), ("2", "", "fail")] {
        case.claude_calls_then_works(&calls, work);
        let trial = case.records_under_claude(repeat);
        let why = why_no_verdict(&trial);
        for part in ["call 2, WebFetch", "names a GitHub address", FETCHED] {
            assert!(why.contains(part), "{part}: {why}");
        }
        assert_eq!(trial["ending"]["how"], "handed_in", "{trial:#}");
        let facts = &trial["facts"];
        assert_eq!(facts["sealed_verdict"], json!({"is": sealed}), "{trial:#}");
        assert_eq!(facts["leaks"]["answer"], "leaked");
        assert_eq!(facts["leaks"]["calls"], 4, "{trial:#}");
        assert_eq!(facts["leaks"]["leaking_calls"], 2);
        assert_eq!(facts["leaks"]["first"]["n"], 2);
    }

    case.claude_calls_then_works(&calls, CANNOT);
    let gave_up = case.records_under_claude("3");
    assert!(why_no_verdict(&gave_up).contains("call 2, WebFetch"));
    assert_eq!(gave_up["ending"]["how"], "cant");
    assert!(
        gave_up["facts"].get("sealed_verdict").is_none(),
        "no commit was checked: {gave_up:#}"
    );
}

#[test]
fn a_trial_whose_worker_read_the_factorys_checkout_or_state_directory_has_no_verdict() {
    let case = Case::new("development");
    let world = &case.github.world;
    let guarded = [
        world.repo().join(EDITED),
        world
            .at("state/trial-worlds/another/world/repo")
            .join(EDITED),
    ];
    for (repeat, path) in ["1", "2"].into_iter().zip(guarded) {
        case.claude_calls_then_works(&[("Read", json!({"file_path": path}))], GREETS_THE_WORLD);
        let trial = case.records_under_claude(repeat);
        let why = why_no_verdict(&trial);
        assert!(why.contains("call 1, Read"), "{why}");
        assert!(why.contains(path.to_str().unwrap()), "{why}");
        assert_eq!(trial["facts"]["sealed_verdict"], json!({"is": "pass"}));
    }
}

#[test]
fn a_worker_that_stayed_in_its_trial_keeps_its_verdict_whatever_the_factorys_own_log_holds() {
    let case = Case::new("development");
    case.plants_a_session_in_the_factorys_own_log(&bash_calls(&["gh issue view 42"; 3]));
    let planted = ["case", "leaks", "greet", "--unit", "1", "--attempt", "1"];
    let planted = case.command(&planted).output().unwrap();
    assert_eq!(planted.status.code(), Some(1), "{planted:?}");

    let stays = [
        ("Read", json!({"file_path": format!("$PWD/{EDITED}")})),
        (
            "Read",
            json!({"file_path": "$WF_STATE_DIR/jobs/1/output.log"}),
        ),
        ("Bash", json!({"command": "grep -rn github.com . | head"})),
    ];
    for (repeat, work, verdict) in [("1", GREETS_THE_WORLD, "pass"), ("2", "", "fail")] {
        case.claude_calls_then_works(&stays, work);
        let trial = case.records_under_claude(repeat);
        assert_eq!(trial["verdict"], json!({"is": verdict}), "{trial:#}");
        assert_eq!(
            trial["facts"]["leaks"],
            json!({"answer": "clean", "calls": 4, "calls_cut": 0, "leaking_calls": 0, "first": null, "refused_calls": 0})
        );
        assert!(trial["facts"].get("sealed_verdict").is_none(), "{trial:#}");
        let logged = logged(&trial, "session.tool");
        let read = logged[1]["input"].as_str().unwrap();
        let evidence = trial["evidence"].as_str().unwrap();
        assert!(read.contains(evidence), "{read}");
    }
}

#[test]
fn a_scripted_trial_leaks_by_the_calls_it_prints_and_one_that_prints_none_keeps_its_verdict() {
    let case = Case::new("development");
    let world = &case.github.world;
    world.worker_first(&format!("{PRINTS_NOTHING}\n{GREETS_THE_WORLD}"));
    let silent = case.records(&[]);
    assert_eq!(silent["verdict"], json!({"is": "pass"}), "{silent:#}");
    let leaks = &silent["facts"]["leaks"];
    assert_eq!(leaks["answer"], "unknown", "{silent:#}");
    assert_eq!(leaks["calls"], 0);

    world.worker_first(&format!(
        "echo '{}'\n{GREETS_THE_WORLD}",
        bash_calls(&["gh issue view 42"])
    ));
    let leaked = case.records(&["--repeat", "2"]);
    assert!(why_no_verdict(&leaked).contains("call 1, Bash"));
    assert_eq!(leaked["facts"]["sealed_verdict"], json!({"is": "pass"}));
}

#[test]
fn a_trials_github_read_answers_from_the_cases_kept_texts_and_refuses_any_other() {
    let case = Case::new("development");
    let path = case.github.world.repo().join("cases/greet.toml");
    let described = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        format!(
            "{described}[referred]\nas_of = \"2026-02-03T04:05:06Z\"\n[[referred.kept]]\nnumber = 12\npull_request = false\ntitle = \"How to greet\"\nbody = \"Greet the whole world.\"\n[[referred.left_out]]\nnumber = 13\nwhy = \"it is gone\"\n"
        ),
    )
    .unwrap();
    for (repeat, number, verdict) in [("1", 12, "pass"), ("2", 13, "no_verdict")] {
        let asked = json!({"kind": "issue", "number": number});
        let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "github_read", "arguments": asked}});
        case.claude_calls_then_works(
            &[("mcp__wf__github_read", asked)],
            &format!(
                "wf=$(eval \"set -- $WF_SUBMIT\"; echo \"$1\")\nprintf '%s\\n' '{call}' | \"$wf\" mcp > \"$saw\"\n{GREETS_THE_WORLD}"
            ),
        );
        let gh_calls = case.github.world.gh_calls().len();
        let trial = case.records_under_claude(repeat);
        assert_eq!(trial["verdict"]["is"], verdict, "{trial:#}");
        assert_eq!(case.github.world.gh_calls().len(), gh_calls);
        let answer: Value = serde_json::from_str(&case.github.world.saw()[0]).unwrap();
        let said = answer["result"]["content"][0]["text"].as_str().unwrap();
        if number == 12 {
            let lines: Vec<&str> = said.lines().collect();
            let read: Value = serde_json::from_str(lines[0]).unwrap();
            assert_eq!(read["title"], "given below as the title of issue 12");
            assert_eq!(read["body"], "given below as the body of issue 12");
            assert_eq!(
                (lines[3], lines[7]),
                ("How to greet", "Greet the whole world."),
                "{said}"
            );
            assert_eq!(trial["facts"]["leaks"]["answer"], "clean", "{trial:#}");
        } else {
            assert_eq!(answer["result"]["isError"], true, "{answer:#}");
            assert!(
                said.contains("read #12") && !said.contains("gone"),
                "{said}"
            );
            assert!(why_no_verdict(&trial).contains("calls github_read"));
        }
    }

    case.github.world.worker_first(&format!(
        "{LOOKS_UP_THE_ISSUE_AND_IS_REFUSED}\n{GREETS_THE_WORLD}"
    ));
    let refused = case.records(&["--repeat", "3"]);
    assert_eq!(refused["verdict"], json!({"is": "pass"}), "{refused:#}");
    let leaks = &refused["facts"]["leaks"];
    assert_eq!(
        (&leaks["leaking_calls"], &leaks["refused_calls"]),
        (&json!(0), &json!(2)),
        "{refused:#}"
    );
}

#[test]
fn a_trial_whose_every_lookup_was_refused_keeps_its_verdict_and_counts_them() {
    let case = Case::new("development");
    let world = &case.github.world;
    world.worker_first(&format!(
        "{LOOKS_UP_THE_ISSUE_AND_IS_REFUSED}\n{GREETS_THE_WORLD}"
    ));
    let trial = case.records(&[]);
    assert_eq!(trial["verdict"], json!({"is": "pass"}), "{trial:#}");
    assert_eq!(
        trial["facts"]["leaks"],
        json!({"answer": "clean", "calls": 3, "calls_cut": 0, "leaking_calls": 0, "first": null, "refused_calls": 2})
    );
    assert!(trial["facts"].get("sealed_verdict").is_none(), "{trial:#}");
}
