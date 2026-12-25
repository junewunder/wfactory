#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Output;
use std::time::Duration;

use os::write_program;
use serde_json::{Value, json};
use test_services::command_in_world;

const SSH: &str = r#"#!/bin/sh
while [ "$1" != -- ]; do shift; done
exec "$HOME/machines/$2"
"#;

const NEVER_ANSWERS: &str = "#!/bin/sh\nexec sleep 600\n";
const LIMIT: Duration = Duration::from_secs(10);
const NOT_ALL_ANSWERED: i32 = 5;

struct World {
    home: tempfile::TempDir,
}

impl World {
    fn with(machines: &[&str]) -> World {
        let world = World {
            home: tempfile::tempdir().unwrap(),
        };
        for dir in ["bin", "machines"] {
            std::fs::create_dir(world.home.path().join(dir)).unwrap();
        }
        write_program(world.home.path().join("bin/ssh"), SSH).unwrap();
        for name in machines {
            let place = ["--checkout", "/there", "--program", "toy"];
            let added = world.toy(&[&["hosts", "add", name][..], &place].concat());
            assert!(added.status.success(), "{added:?}");
        }
        world
    }

    fn runs(&self, machine: &str, script: &str) {
        write_program(self.home.path().join("machines").join(machine), script).unwrap();
    }

    fn answers(&self, machine: &str, status: &Value) {
        self.runs(
            machine,
            &format!("#!/bin/sh\ncat <<'STATUS'\n{status}\nSTATUS\n"),
        );
    }

    fn toy(&self, args: &[&str]) -> Output {
        let home = self.home.path();
        command_in_world(env!("CARGO_BIN_EXE_toy"), home)
            .args(args)
            .current_dir(home)
            .env("HOME", home)
            .env("PATH", format!("{}/bin:/usr/bin:/bin", home.display()))
            .env("WF_STATE_DIR", home.join("state"))
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap()
    }

    fn every_machine(&self, more: &[&str]) -> (Option<i32>, String) {
        let limit = format!("{}s", LIMIT.as_secs());
        let asks = ["status", "--all-machines", "--answer-within", &limit];
        let ran = self.toy(&[&asks[..], more].concat());
        (ran.status.code(), String::from_utf8(ran.stdout).unwrap())
    }

    fn every_machine_as_json(&self) -> (Option<i32>, Value) {
        let (code, said) = self.every_machine(&["--json"]);
        (code, serde_json::from_str(&said).unwrap())
    }

    fn this_machine(&self) -> String {
        let listed = self.toy(&["hosts", "list", "--json"]);
        let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
        listed["this_machine"].as_str().unwrap().to_owned()
    }
}

fn line_of<'a>(said: &'a str, machine: &str) -> &'a str {
    said.lines()
        .find(|line| line.starts_with(machine))
        .unwrap_or_else(|| panic!("no line for {machine}: {said}"))
}

fn at_work(run: u32, stack_lander: bool) -> Value {
    json!({
        "z_first": 1.50,
        "needs_the_owner": {"stranded_run": null, "low_disk": false, "questions": [], "stuck": []},
        "run": {"id": run, "until": "2100-01-02T03:04:05Z"},
        "lanes": [
            {"lane": "lane-1", "running": true, "unit": 5},
            {"lane": "lane-2", "running": true, "unit": null},
        ],
        "stack_lander": stack_lander.then(|| json!({"running": true})),
        "landed": {"since": "2030-01-01T00:00:00Z", "units": [{"unit": 1}, {"unit": 2}]},
        "a_field_of_the_future": {"b": 18_446_744_073_709_551_615_u64, "a": null},
    })
}

#[test]
fn two_machines_have_a_full_line_and_the_one_that_never_answers_is_named_within_the_limit() {
    let world = World::with(&["attic", "barn", "den"]);
    world.answers("attic", &at_work(7, true));
    world.answers("barn", &at_work(8, false));
    world.answers("den", &at_work(9, false));
    let (code, said) = world.every_machine(&[]);
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("nothing needs you\n"), "{said}");

    world.runs("den", NEVER_ANSWERS);
    let began = os::call_began();
    let (code, said) = world.every_machine(&[]);
    let took = began.elapsed();
    assert!(took < LIMIT * 6, "it took {took:?}");
    assert_eq!(code, Some(NOT_ALL_ANSWERED), "{said}");
    for (machine, run, lands) in [
        ("attic", "run 7 open until 2100-01-", ", lands stacks"),
        ("barn", "run 8 open until 2100-01-", ", lands no stacks"),
    ] {
        let line = line_of(&said, machine);
        assert!(line.starts_with(&format!("{machine}: {run}")), "{line}");
        assert!(
            line.contains("1 of 2 lanes at work, 2 units landed in this run"),
            "{line}"
        );
        assert!(line.ends_with(lands), "{line}");
    }
    let silent = line_of(&said, "den");
    assert!(
        silent.starts_with("den did not answer: no answer within 10s"),
        "{silent}"
    );
    assert!(
        silent.contains("last known state is from ") && silent.contains(" ago: run 9 open"),
        "{silent}"
    );
    assert!(
        said.contains("nothing needs you on the machines that answered"),
        "{said}"
    );
}

#[test]
fn the_exit_code_and_the_json_tell_a_machine_that_failed_from_one_with_nothing_to_report() {
    let world = World::with(&["attic", "den"]);
    let no_state = r#"#!/bin/sh
echo '{"no_state":{"message":"there is no factory state"}}'
exit 4
"#;
    world.runs("attic", no_state);
    world.runs("den", no_state);
    let (code, json) = world.every_machine_as_json();
    assert_eq!(code, Some(0), "{json}");
    assert_eq!(json["machines"]["den"]["answer"], "no_state");

    for (script, answer, why) in [
        (
            "echo 'No route to host' >&2; exit 255",
            "no_answer",
            "No route",
        ),
        (
            "echo 'no such program' >&2; exit 127",
            "failed",
            "no such program",
        ),
        ("echo welcome", "failed", "something other than"),
    ] {
        world.runs("den", &format!("#!/bin/sh\n{script}\n"));
        let (code, json) = world.every_machine_as_json();
        assert_eq!(code, Some(NOT_ALL_ANSWERED), "{json}");
        let den = &json["machines"]["den"];
        assert_eq!(den["answer"], answer);
        assert!(den["why"].as_str().unwrap().contains(why), "{den}");
        assert!(den["last_known"]["age_seconds"].is_u64(), "{den}");
        assert_eq!(json["machines"]["attic"]["answer"], "no_state");
    }
}

#[test]
fn every_machine_is_asked_at_once() {
    let world = World::with(&["attic", "den"]);
    for (machine, tells, waits) in [
        (
            "attic",
            ": > \"$HOME/attic-asked\"",
            test_services::wait_in_sh!(until r#"[ -e "$HOME/den-asked" ]"#, "den to be asked"),
        ),
        (
            "den",
            ": > \"$HOME/den-asked\"",
            test_services::wait_in_sh!(until r#"[ -e "$HOME/attic-asked" ]"#, "attic to be asked"),
        ),
    ] {
        world.runs(
            machine,
            &format!("#!/bin/sh\n{tells}\n{waits}\necho '{{}}'\n"),
        );
    }
    let (code, said) = world.every_machine(&[]);
    assert_eq!(code, Some(0), "{said}");
}

#[test]
fn two_stack_landers_are_pointed_out_and_json_holds_each_status_unchanged() {
    let world = World::with(&["attic", "den"]);
    let (attic, den) = (at_work(7, true), at_work(9, true));
    world.answers("attic", &attic);
    world.answers("den", &den);
    let (code, said) = world.every_machine(&[]);
    assert_eq!(code, Some(0), "{said}");
    assert!(
        said.contains("2 machines have a stack lander, and only one should: attic, den."),
        "{said}"
    );
    let (_, json) = world.every_machine_as_json();
    for (name, given) in [("attic", &attic), ("den", &den)] {
        assert_eq!(
            json["machines"][name]["status"].to_string(),
            given.to_string()
        );
    }
    assert_eq!(json["stack_landers"]["on"], json!(["attic", "den"]));
    assert_eq!(json["stack_landers"]["wrong"], "several");
}

#[test]
fn a_machine_with_an_older_wf_has_a_line_and_what_waits_there_has_its_whole_command() {
    let world = World::with(&["den"]);
    let older = json!({
        "run": {"id": 3},
        "needs_the_owner": {"stuck": [{"unit": 12, "title": "the parser", "why": "it broke"}]},
    });
    world.answers("den", &older);
    let (code, said) = world.every_machine(&[]);
    assert_eq!(code, Some(0), "{said}");
    let line = line_of(&said, "den");
    assert!(line.starts_with("den: run 3 open "), "{line}");
    assert!(
        line.contains("does not say whether it lands stacks"),
        "{line}"
    );
    assert!(
        said.contains(
            "  den: unit 12 \"the parser\" is stuck: it broke\n    toy --machine den tracker requeue 12 --note WHY\n"
        ),
        "{said}"
    );
}

#[test]
fn the_command_shown_for_a_question_on_this_machine_answers_it() {
    let world = World::with(&[]);
    let asked = world.toy(&[
        "tracker",
        "question",
        "add",
        "Which one?",
        "--option",
        "left=Left::nothing",
        "--option",
        "right=Right::nothing",
    ]);
    assert!(asked.status.success(), "{asked:?}");
    let (code, json) = world.every_machine_as_json();
    assert_eq!(code, Some(0), "{json}");
    assert_eq!(json["machines"][world.this_machine()]["answer"], "status");
    let need = &json["needs_the_operator"][0];
    assert!(
        need["what"]
            .as_str()
            .unwrap()
            .contains("KEY is one of left, right"),
        "{need}"
    );
    let command = need["command"].as_str().unwrap().replace("KEY", "left");
    let words: Vec<&str> = command.split(' ').skip(1).collect();
    let answered = world.toy(&words);
    assert!(answered.status.success(), "{command}: {answered:?}");
    let (_, said) = world.every_machine(&[]);
    assert!(said.contains("nothing needs you\n"), "{said}");
    assert!(said.contains("no other machine is listed"), "{said}");
}
