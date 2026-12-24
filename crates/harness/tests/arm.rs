#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use support::github::GitHub;
use support::{World, answers, logged, succeeds};
use wf::{Value, json};

const STANDING: [&str; 2] = ["current", "minimal"];

fn works_a_trial_under(world: &World, arm: &str) -> Value {
    let payload = json!({"assignment": world.freezes_an_issue(), "arm": arm}).to_string();
    let add = ["tracker", "add", "Say hello", "--kind", "trial"];
    succeeds(world.trial(&[&add[..], &["--payload", &payload]].concat()));
    succeeds(world.trial(&["lane", "--name", "t", "--until-empty"]));
    let given = logged(&world.at("state"), "arm.given");
    let [given] = &given[..] else {
        panic!("not one session: {given:#?}");
    };
    given.clone()
}

#[test]
fn an_arm_is_shown_with_the_fingerprint_sizes_and_prompt_its_sessions_get() {
    for arm in STANDING {
        let world = World::new();
        let given = works_a_trial_under(&world, arm);
        let shown = answers(world.usual(&["--json", "arm", "show", arm]));
        for same in ["fingerprint", "rules_bytes"] {
            assert_eq!(shown[same], given[same], "{arm} {same}");
        }
        let by_fingerprint = [
            "--json",
            "arm",
            "show",
            "--fingerprint",
            given["fingerprint"].as_str().unwrap(),
        ];
        assert_eq!(answers(world.usual(&by_fingerprint)), shown);

        let bytes = usize::try_from(shown["prompt_bytes"].as_u64().unwrap()).unwrap();
        let from_the_arm = shown["sent_prompt"].as_str().unwrap()[..bytes]
            .replace("github:OWNER/REPO#1", "github:o/r#42");
        let (role, sent) = &world.prompts()[0];
        assert_eq!(role, "work");
        assert!(sent.starts_with(&from_the_arm), "{from_the_arm}\n\n{sent}");
        assert_eq!(
            logged(&world.at("state"), "arm.given").len(),
            1,
            "Show an arm without logging a session that never ran"
        );
    }
}

#[test]
fn the_standing_arms_are_listed_with_their_fingerprints() {
    let world = World::new();
    let listed = answers(world.usual(&["--json", "arm", "list"]));
    let names: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|arm| arm["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, STANDING);
    let human = String::from_utf8(succeeds(world.usual(&["arm", "list"])).stdout).unwrap();
    for arm in listed.as_array().unwrap() {
        let shown = answers(world.usual(&["--json", "arm", "show", arm["name"].as_str().unwrap()]));
        assert_eq!(shown["fingerprint"], arm["fingerprint"]);
        assert!(
            human.contains(arm["fingerprint"].as_str().unwrap()),
            "{human}"
        );
    }
}

#[test]
fn an_unknown_name_or_fingerprint_fails_and_names_the_standing_arms() {
    let world = World::new();
    for asked in [&["curent"][..], &["--fingerprint", "0123abcd"]] {
        let output = world
            .usual(&[&["arm", "show"], asked].concat())
            .output()
            .unwrap();
        assert!(!output.status.success(), "{asked:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{asked:?}: {output:?}");
        let said = String::from_utf8(output.stderr).unwrap();
        assert!(said.contains(asked[asked.len() - 1]), "{said}");
        for arm in STANDING {
            assert!(said.contains(arm), "{asked:?}: {said}");
        }
    }
}

#[test]
fn an_arm_is_shown_by_its_name_or_its_fingerprint_and_not_both() {
    let world = World::new();
    for asked in [&[][..], &["current", "--fingerprint", "0123abcd"]] {
        let output = world
            .usual(&[&["arm", "show"], asked].concat())
            .output()
            .unwrap();
        assert!(!output.status.success(), "{asked:?}: {output:?}");
    }
}

#[test]
fn an_issue_worked_a_second_way_is_shown_beside_the_first_and_its_reviewer_is_not_told() {
    const SECOND: &str = "current+no-first-inputs+no-rules";
    let github = GitHub::with_a_ready_issue();
    let runs = |args: &[&str]| {
        let mut command = github.runs(args);
        command.env("WFACTORY_SECOND_ARM", SECOND);
        command
    };
    let unset = succeeds(github.runs(&["arm", "compare"]));
    let unset = String::from_utf8(unset.stdout).unwrap();
    assert!(unset.contains("WFACTORY_SECOND_ARM is not set"), "{unset}");

    succeeds(runs(&["lane", "--name", "t", "--once"]));
    let state = github.world.at("state");
    for event in ["arm.picked", "arm.given"] {
        let logged = logged(&state, event);
        assert!(!logged.is_empty(), "{event}");
        assert!(logged.iter().all(|it| it["arm"] == SECOND), "{logged:?}");
    }
    let rule = "`cargo xtask check` is the gate: it passes at every commit.";
    for (role, prompt) in github.world.prompts() {
        assert!(!prompt.contains(SECOND), "{role}: {prompt}");
        assert!(!prompt.contains(rule), "{role}: {prompt}");
    }

    for command in [
        runs(&["--json", "arm", "compare"]),
        github.runs(&["--json", "arm", "compare", "--second", SECOND]),
    ] {
        let shown = answers(command);
        let share = &shown["share"];
        assert_eq!(share["enough_to_tell"], false, "{shown:#}");
        assert_eq!([&share["set"], &share["now"]], [50, 50], "{shown:#}");
        let units = [0, 1].map(|side| shown["sides"][side]["units"].as_u64());
        assert_eq!(units, [Some(0), Some(1)], "{shown:#}");
    }
    let human = succeeds(runs(&["arm", "compare"]));
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(human.contains("Too few units to tell"), "{human}");
}
