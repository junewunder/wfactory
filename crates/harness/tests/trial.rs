#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use serde_json::{Value, json};
use support::{EDITED, GATE_FINDING, World, answers, git, succeeds, told};

fn worked(world: &World) -> Value {
    worked_on(world, &json!({"assignment": world.freezes_an_issue()}))
}

fn worked_on(world: &World, payload: &Value) -> Value {
    succeeds(world.trial(&[
        "tracker",
        "add",
        "Say hello",
        "--kind",
        "trial",
        "--payload",
        &payload.to_string(),
    ]));
    succeeds(world.trial(&["lane", "--name", "t", "--until-empty"]));
    answers(world.trial(&["--json", "tracker", "show", "1"]))
}

fn handed_in(world: &World, unit: &Value) -> String {
    let shown = unit.to_string();
    let (_, rest) = shown
        .split_once("finished: handed in ")
        .unwrap_or_else(|| panic!("no note names a commit: {unit:#}"));
    let commit: String = rest.chars().take_while(char::is_ascii_hexdigit).collect();
    git(&world.repo(), &["show", &format!("{commit}:{EDITED}")])
}

#[test]
fn a_trial_unit_ends_done_naming_the_commit_handed_in_and_nothing_is_published() {
    let world = World::new();
    let before = world.origin_refs();
    let unit = worked(&world);
    assert!(unit.to_string().contains(r#""state":"done""#), "{unit:#}");
    assert_eq!(handed_in(&world, &unit), "hello");
    let prompts = world.prompts();
    let roles: Vec<&str> = prompts.iter().map(|(role, _)| role.as_str()).collect();
    assert_eq!(roles, ["work", "review"]);
    for (role, prompt) in &prompts {
        assert!(
            prompt.contains("github:o/r#42") && prompt.contains("issue.json"),
            "{role}: {prompt}"
        );
    }
    assert_eq!(world.cargo_calls(), ["xtask check"]);
    assert_eq!(world.gh_calls(), [""; 0]);
    assert_eq!(world.origin_refs(), before);
}

#[test]
fn a_commit_the_gate_fails_goes_back_to_a_session_that_reads_the_findings() {
    let world = World::new();
    world.gate_needs_lines(2);
    let unit = worked(&world);
    assert_eq!(handed_in(&world, &unit), "hello\nhello");
    let prompts = world.prompts();
    let hears: Vec<(&str, bool)> = prompts
        .iter()
        .map(|(role, prompt)| (role.as_str(), prompt.contains(GATE_FINDING)))
        .collect();
    assert_eq!(hears, [("work", false), ("work", true), ("review", false)]);
    assert_eq!(world.cargo_calls().len(), 2);
    assert_eq!(world.gh_calls(), [""; 0]);
}

#[test]
fn later_edits_to_the_issue_do_not_replace_the_gathered_acceptance_command() {
    let world = World::new();
    let source = world.freezes_an_issue();
    let mut issue = support::issue();
    let command = format!(r#"test -f {EDITED} && test "$(wc -l < {EDITED})" -eq 2"#);
    issue["body"] = json!(format!("```acceptance\n{command}\n```"));
    std::fs::write(&source, issue.to_string()).unwrap();
    issue["body"] = json!("```acceptance\nexit 75\n```");
    world.workers_edit_by(&format!(
        "echo hello >> {EDITED}\nprintf '%s' '{issue}' > '{}'",
        source.display()
    ));
    let unit = worked_on(&world, &json!({"assignment": source}));
    assert_eq!(handed_in(&world, &unit), "hello\nhello");
    assert!(world.prompts()[1].1.contains(&command));
    assert!(world.gh_calls().is_empty());
}

#[test]
fn the_resumed_worker_the_gate_repair_and_the_reviewer_read_the_owners_later_words() {
    let world = World::new();
    let source = world.freezes_an_issue();
    world.gate_needs_lines(2);
    world.worker_first(
        r#"wf=$(eval "set -- $WF_SUBMIT"; echo "$1")
call() {
  printf '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"%s","arguments":%s}}\n' "$1" "$2" | "$wf" mcp
}
call read_inputs '{}' >> "$saw"
if [ "$(wc -l < "$saw")" -eq 1 ]; then
  call ask_owner '{"question":"Greet whom?","options":[{"key":"all","label":"Everyone","changes":"Greet the whole world."},{"key":"one","label":"One reader","changes":"Greet the reader."}]}'
  call ask_owner '{"question":"In capitals?"}'
  eval "$WF_SUBMIT --outcome needs --report 'Greet whom?'"
  exit 0
fi"#,
    );
    let waiting = worked_on(&world, &json!({"assignment": source}));
    assert!(
        waiting.to_string().contains(r#""state":"waiting""#),
        "{waiting:#}"
    );
    let comment = json!({
        "author": "keeper", "association": "OWNER", "voice": "owner",
        "createdAt": "2026-02-01T04:05:06Z", "edited": false,
        "body": "Use two lines.", "url": "https://github.test/o/r/issues/42#issuecomment-1"
    });
    let mut issue: Value = serde_json::from_slice(&std::fs::read(&source).unwrap()).unwrap();
    issue["comments"] = json!([comment]);
    std::fs::write(source, issue.to_string()).unwrap();
    succeeds(world.trial(&[
        "tracker",
        "answer",
        "1",
        "all",
        "--note",
        "Include everyone.",
    ]));
    succeeds(world.trial(&["tracker", "withdraw", "2", "--note", "Either case works."]));
    succeeds(world.trial(&["lane", "--name", "t", "--until-empty"]));

    let prompts = world.prompts();
    let roles: Vec<_> = prompts.iter().map(|(role, _)| role.as_str()).collect();
    assert_eq!(roles, ["work", "work", "review"]);
    assert!(prompts[1].1.contains(GATE_FINDING));
    assert_eq!(world.cargo_calls().len(), 2);
    assert!(world.gh_calls().is_empty());
    let inputs: Vec<_> = world
        .saw()
        .iter()
        .map(|line| {
            let response: Value = serde_json::from_str(line).unwrap();
            response["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(inputs.len(), 4);
    let first = &inputs[0];
    assert!(
        first.starts_with("# .wf-gathered/issue.json\n\n"),
        "{first}"
    );
    assert!(!first.contains("Use two lines.") && !first.contains("updates.json"));
    for (step, read) in ["resumed", "repair", "review"]
        .into_iter()
        .zip(&inputs[1..])
    {
        assert!(
            read.starts_with(first),
            "Keep issue.json byte-identical for {step}: {read}"
        );
        let (_, updates) = read
            .split_once("# .wf-gathered/updates.json\n\n")
            .unwrap_or_else(|| {
                panic!("Give {step} the answers and discussion in read_inputs: {read}")
            });
        let updates: Value = serde_json::from_str(updates).unwrap();
        assert_eq!(
            updates,
            json!({
                "answers": [
                    {"question":1, "title":"Greet whom?", "reply":{
                        "kind":"answered", "option":{"key":"all","label":"Everyone","changes":"Greet the whole world."},
                        "note":"Include everyone."
                    }},
                    {"question":2, "title":"In capitals?", "reply":{"kind":"withdrawn","note":"Either case works."}}
                ],
                "changedSinceFirstGathered": [{"change":"commentAdded", "comment":comment}]
            }),
            "Give {step} every resolution and every change since the first gathering"
        );
    }
}

#[test]
fn a_trial_unit_may_name_its_arm_and_an_unknown_one_starts_no_session() {
    let naming = |arm: &str| {
        let world = World::new();
        let payload = json!({"assignment": world.freezes_an_issue(), "arm": arm});
        let unit = worked_on(&world, &payload);
        (unit.to_string(), world.prompts().len())
    };
    for arm in [
        "current",
        "minimal",
        "current+no-job-build",
        "current+no-tool-read_inputs",
    ] {
        let (ended, sessions) = naming(arm);
        assert!(ended.contains("finished: handed in "), "{arm}: {ended}");
        assert_eq!(sessions, 2, "{arm}");
    }
    let (ended, sessions) = naming("curent");
    assert!(ended.contains("Its arms: current"), "{ended}");
    assert_eq!(sessions, 0);
}

#[test]
fn a_trial_with_no_stand_in_hides_the_tool_its_arm_names_from_claude() {
    let world = World::new();
    world.claude_records_its_calls();
    let payload = json!({
        "assignment": world.freezes_an_issue(),
        "arm": "current+no-tool-read_inputs",
    });
    let add = [
        "tracker",
        "add",
        "Say hello",
        "--kind",
        "trial",
        "--payload",
        &payload.to_string(),
    ];
    for args in [&add[..], &["lane", "--name", "t", "--until-empty"]] {
        let mut command = world.trial(args);
        command.env_remove("WFACTORY_TRIAL_WORKER");
        succeeds(command);
    }
    support::only_the_work_session_lacks(&world.claude_calls(), "read_inputs");
}

#[test]
fn github_read_refuses_in_a_trial_without_running_gh() {
    let world = World::new();
    let call = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": "github_read", "arguments": {"kind": "issue", "number": 42}},
    });
    let output = told(world.trial(&["mcp"]), &call);
    let answer: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {output:?}"));
    assert_eq!(answer["result"]["isError"], true, "{answer:#}");
    assert_eq!(world.gh_calls(), [""; 0]);
    told(world.usual(&["mcp"]), &call);
    assert_eq!(world.gh_calls().len(), 1, "the usual factory asks gh");
}

#[test]
fn only_a_trial_takes_the_worker_the_variable_names() {
    let world = World::new();
    let provider = |command| answers(command)["provider"].clone();
    assert_eq!(provider(world.usual(&["--json", "usage"])), "claude");
    assert_eq!(provider(world.trial(&["--json", "usage"])), Value::Null);
}
