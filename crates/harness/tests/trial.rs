#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use serde_json::{Value, json};
use support::{EDITED, GATE_FINDING, World, answers, git, logged, succeeds, told};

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
fn the_gate_and_the_shell_of_a_trial_never_hear_of_it_and_its_sessions_tools_still_do() {
    let world = World::new();
    let heard = world.at("heard");
    world.gate_first(&format!("env >> '{}'", heard.display()));
    world.worker_first(&format!(
        r#"env >> '{}'
wf=$(eval "set -- $WF_SUBMIT"; echo "$1")
printf '{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{}}}}\n' | "$wf" mcp >> "$saw""#,
        heard.display()
    ));
    let unit = worked(&world);
    assert_eq!(handed_in(&world, &unit), "hello");
    let heard = std::fs::read_to_string(heard).unwrap();
    assert!(heard.contains("WF_STATE_DIR="), "{heard}");
    assert!(
        !heard.contains("WFACTORY_TRIAL"),
        "Keep the trial switches out of what a trial runs: tests of this repository start the factory, and would get a trial's: {heard}"
    );
    let served = world.saw().join("\n");
    assert!(served.contains("wfactory-trial"), "{served}");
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
    support::make_an_empty_state(&world.at("state"));
    let provider = |command| answers(command)["provider"].clone();
    assert_eq!(provider(world.usual(&["--json", "usage"])), "claude");
    assert_eq!(provider(world.trial(&["--json", "usage"])), Value::Null);
}

const PLANNED: &str = "current+plan-first";
const RESERVED: &str = "body/the-owners-call";
const HANDS_IN: &str = r#"wf=$(eval "set -- $WF_SUBMIT"; echo "$1")
asks() {
  printf '{"jsonrpc":"2.0","id":1,"method":"%s","params":%s}\n' "$1" "$2" | "$wf" mcp
}
plans() {
  asks tools/call '{"name":"plan","arguments":'"$1"'}' >> "$saw"
}
is_working() {
  ! grep -q 'You are reviewing this work' "$WF_PROMPT_FILE"
}"#;
const PLANS: &str = r#"is_working && plans '{"approach":"Write one line.","choices":[]}'"#;

struct Worked {
    arm: String,
    world: World,
    unit: Value,
}

impl Worked {
    fn under(arm: &str, body: &str, worker: &str) -> Worked {
        let world = World::new();
        world.worker_first(&format!("{HANDS_IN}\n{worker} || true"));
        let source = world.freezes_an_issue();
        let mut issue = support::issue();
        issue["body"] = json!(body);
        std::fs::write(&source, issue.to_string()).unwrap();
        let payload = json!({"assignment": source, "arm": arm}).to_string();
        let mut worked = Worked {
            arm: arm.to_owned(),
            world,
            unit: Value::Null,
        };
        succeeds(worked.trial(&[
            "tracker",
            "add",
            "Say hello",
            "--kind",
            "trial",
            "--payload",
            &payload,
        ]));
        worked.goes_on();
        worked
    }

    fn trial(&self, args: &[&str]) -> std::process::Command {
        let mut command = self.world.trial(args);
        command.env("WFACTORY_TRIAL_ARM", &self.arm);
        command
    }

    fn goes_on(&mut self) {
        succeeds(self.trial(&["lane", "--name", "t", "--until-empty"]));
        self.unit = answers(self.trial(&["--json", "tracker", "show", "1"]));
    }

    fn roles(&self) -> Vec<String> {
        self.world
            .prompts()
            .into_iter()
            .map(|(role, _)| role)
            .collect()
    }

    fn first_prompt(&self) -> String {
        self.world.prompts()[0]
            .1
            .replace(&self.world.at("").display().to_string(), "WORLD/")
    }

    fn logged(&self, name: &str) -> Vec<Value> {
        logged(&self.world.at("state"), name)
    }
}

#[test]
fn work_with_no_plan_reaches_the_gate_only_where_the_arm_asks_for_none() {
    let lists = r#"is_working && asks tools/list '{}' >> "$saw""#;
    let [without, planned] =
        ["current", PLANNED].map(|arm| Worked::under(arm, "Greet the reader.", lists));

    assert_eq!(without.world.cargo_calls(), ["xtask check"]);
    assert_eq!(without.roles(), ["work", "review"]);
    assert_eq!(handed_in(&without.world, &without.unit), "hello");

    assert_eq!(planned.world.cargo_calls(), [""; 0]);
    assert_eq!(planned.roles(), ["work"; 3]);
    for (_, prompt) in &planned.world.prompts()[1..] {
        assert!(prompt.contains("no plan was accepted"), "{prompt}");
    }
    let ended = planned.unit.to_string();
    assert!(ended.contains("no accepted plan"), "{ended}");

    for (worked, lists_it) in [(&without, false), (&planned, true)] {
        let offered: Value = serde_json::from_str(&worked.world.saw()[0]).unwrap();
        let tools = offered["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.iter().any(|tool| tool["name"] == "plan"), lists_it);
        assert!(
            !tools.iter().any(|tool| tool["name"] == "report_defect"),
            "A trial never reaches GitHub, so offer it no tool that files an issue: {tools:#?}"
        );
    }
    assert_eq!(
        without.first_prompt(),
        planned.first_prompt(),
        "Say what the arm needs said in its tool, or the arms differ in their prompt too"
    );
    let fingerprint = |worked: &Worked| worked.logged("arm.given")[0]["fingerprint"].clone();
    assert_ne!(fingerprint(&without), fingerprint(&planned));
}

#[test]
fn trials_whose_sessions_differ_only_by_an_effort_set_for_the_unit_have_other_fingerprints() {
    let fingerprint_at = |effort: Option<&str>| {
        let world = World::new();
        let payload = json!({"assignment": world.freezes_an_issue()}).to_string();
        succeeds(world.trial(&[
            "tracker",
            "add",
            "Say hello",
            "--kind",
            "trial",
            "--payload",
            &payload,
        ]));
        if let Some(effort) = effort {
            succeeds(world.trial(&[
                "settings", "set", "--unit", "1", "--effort", effort, "--note", "try it",
            ]));
        }
        succeeds(world.trial(&["lane", "--name", "t", "--until-empty"]));
        let state = world.at("state");
        let given = &logged(&state, "arm.given")[0];
        let started = &logged(&state, "worker.selected")[0];
        mining::Fingerprints::logged(&given["fingerprint"], &given["fingerprints_by_effort"])
            .of_a_session_at(started["effort_set"].as_str())
            .unwrap()
            .to_owned()
    };
    let [unset, named_in_code, low, max] = std::thread::scope(|scope| {
        [None, Some("high"), Some("low"), Some("max")]
            .map(|effort| scope.spawn(move || fingerprint_at(effort)))
            .map(|trial| trial.join().unwrap())
    });
    assert_eq!(unset, named_in_code, "both ran at the same effort");
    assert_ne!(unset, low);
    assert_ne!(unset, max);
    assert_ne!(low, max);
}

#[test]
fn work_that_follows_an_accepted_plan_reaches_the_gate() {
    let planned = Worked::under(PLANNED, "Greet the reader.", PLANS);
    assert_eq!(handed_in(&planned.world, &planned.unit), "hello");
    assert_eq!(planned.world.cargo_calls(), ["xtask check"]);
    assert_eq!(planned.roles(), ["work", "review"]);
    assert_eq!(planned.logged("plan.accepted").len(), 1);
}

#[test]
fn a_plan_that_picks_a_reserved_option_is_refused_in_the_log_and_one_that_leaves_it_passes() {
    let planned = Worked::under(
        PLANNED,
        "## The owner's call\n\n- Hello.\n- Hi.",
        &format!(
            r#"is_working && plans '{{"approach":"Say hello.","choices":[{{"what":"Greeting","decision":{{"pick":"Hello"}},"reservation":{{"key":"{RESERVED}"}}}}]}}' && plans '{{"approach":"Take the greeting as an argument.","choices":[{{"what":"Greeting","decision":"leaveToOwner","reservation":{{"key":"{RESERVED}"}}}}]}}'"#
        ),
    );
    let refused = planned.logged("plan.refused");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!([&refused[0]["unit"], &refused[0]["attempt"]], [1, 1]);
    let why = refused[0]["why"].as_str().unwrap();
    assert!(why.contains(RESERVED) && why.contains("picks"), "{why}");
    assert_eq!(planned.logged("plan.accepted").len(), 1);
    assert_eq!(planned.world.cargo_calls(), ["xtask check"]);
}

#[test]
fn a_worker_told_it_had_no_plan_can_put_the_tree_back_plan_and_reach_the_gate() {
    let planned = Worked::under(
        PLANNED,
        "Greet the reader.",
        r#"back=$(sed -n 's/.*`\(git restore --source=[0-9a-f]* --staged --worktree :\/\)`.*/\1/p' "$WF_PROMPT_FILE")
if is_working && [ -n "$back" ]; then
  plans '{"approach":"Write one line.","choices":[]}'
  $back
  plans '{"approach":"Write one line.","choices":[]}'
fi"#,
    );
    let refused = planned.logged("plan.refused");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0]["why"].as_str().unwrap().contains(EDITED));
    assert_eq!(planned.roles(), ["work", "work", "review"]);
    assert_eq!(planned.world.cargo_calls(), ["xtask check"]);
    assert_eq!(handed_in(&planned.world, &planned.unit), "hello");
}

#[test]
fn a_plan_may_pick_a_reserved_option_once_the_owner_answered_this_units_question() {
    let mut planned = Worked::under(
        PLANNED,
        "## The owner's call\n\n- Hello.\n- Hi.",
        &format!(
            r#"pick='{{"approach":"Say hello.","choices":[{{"what":"Greeting","decision":{{"pick":"Hello"}},"reservation":{{"key":"{RESERVED}","answeredBy":{{"question":1}}}}}}]}}'
is_working && plans "$pick" && if grep -q '"isError":true' "$saw" && [ "$(wc -l < "$saw")" -eq 1 ]; then
  asks tools/call '{{"name":"ask_owner","arguments":{{"question":"Which greeting?"}}}}'
  eval "$WF_SUBMIT --outcome needs --report 'Which greeting?'"
  exit 0
fi"#
        ),
    );
    assert!(planned.unit.to_string().contains(r#""state":"waiting""#));
    assert_eq!(planned.logged("plan.refused").len(), 1);
    succeeds(planned.trial(&["tracker", "answer", "1", "--note", "Hello."]));
    planned.goes_on();
    assert_eq!(planned.logged("plan.refused").len(), 1);
    assert_eq!(planned.logged("plan.accepted").len(), 1);
    assert_eq!(planned.world.cargo_calls(), ["xtask check"]);
}
