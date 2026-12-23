#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use support::World;
use wf::{Value, json};

const TOOL: &str = "experiments_tried";
const ANSWER_MAX_BYTES: usize = 12_000;

struct Fixture {
    world: World,
}

impl Fixture {
    fn new() -> Fixture {
        let world = World::new();
        std::fs::create_dir(world.repo().join("experiments")).unwrap();
        Fixture { world }
    }

    fn holds(&self, number: usize, record: &str) {
        let id = format!("E-{number:03}");
        let path = self.world.repo().join(format!("experiments/{id}.toml"));
        std::fs::write(path, format!("id = \"{id}\"\ngoal = \"#12\"\n{record}")).unwrap();
    }

    fn holds_fifty(&self, record: impl Fn(usize) -> String) {
        for number in 1..=50 {
            self.holds(number, &record(number));
        }
    }

    fn replies(&self, asked: &[Value]) -> Vec<String> {
        let output = support::told_each(self.world.usual(&["mcp"]), asked);
        let replies: Vec<String> = String::from_utf8(output.stdout.clone())
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        assert_eq!(replies.len(), asked.len(), "{output:?}");
        replies
    }

    fn answers(&self, arguments: &Value) -> (bool, String) {
        let call = request("tools/call", &json!({"name": TOOL, "arguments": arguments}));
        let reply: Value = serde_json::from_str(&self.replies(&[call])[0]).unwrap();
        let result = &reply["result"];
        (
            result["isError"].as_bool().unwrap_or_default(),
            result["content"][0]["text"]
                .as_str()
                .unwrap_or_else(|| panic!("{reply}"))
                .to_owned(),
        )
    }

    fn says(&self, about: &str) -> String {
        let (refused, text) = self.answers(&json!({ "about": about }));
        assert!(!refused, "{text}");
        text
    }

    fn refuses(&self, arguments: &Value) -> String {
        let (refused, text) = self.answers(arguments);
        assert!(refused, "{text}");
        text
    }
}

fn request(method: &str, params: &Value) -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
}

fn closed(name: &str, finding: &str) -> String {
    format!(
        r#"name = "{name}"
status = "closed"
question = "Does a made-up nudge help?"
outcome = "refuted"
learned = ["{finding}", "It was read."]
uncertain = "Whether two help."
next = "Do two nudges help?"
"#
    )
}

fn entries(answer: &str) -> Vec<&str> {
    answer
        .split("\n\n")
        .filter(|part| part.contains("\nQuestion: "))
        .collect()
}

#[test]
fn a_word_from_a_former_name_returns_the_closed_experiment_with_what_it_found() {
    let fixture = Fixture::new();
    let renamed = closed("Issue wording test", "It did not help.")
        + "former_names = [\"Lantern reminder\"]\n";
    fixture.holds(1, &renamed);
    fixture.holds(2, &closed("Unrelated", "It changed nothing."));
    let expected = "Issue wording test (E-001)\n\
        Question: Does a made-up nudge help?\n\
        Status: closed\n\
        Outcome: refuted\n\
        Finding: It did not help.\n\
        Finding: It was read.\n\
        Uncertain: Whether two help.\n\
        Next question: Do two nudges help?\n\
        \n\
        No more matched. `experiment show` with an id prints one in full, and `experiment find` lists every match.";
    assert_eq!(fixture.says("the LANTERN idea"), expected);
}

#[test]
fn a_word_only_a_finding_has_returns_its_experiment_and_no_match_says_so() {
    let fixture = Fixture::new();
    let nothing = fixture.says("lantern");
    assert!(nothing.starts_with("No experiment"), "{nothing}");
    fixture.holds(1, &closed("Alpha", "The lantern was ignored."));
    let found = fixture.says("lantern");
    assert!(found.starts_with("Alpha (E-001)\n"), "{found}");
    assert_eq!(fixture.says("unheard-of"), nothing);
}

#[test]
fn what_every_session_is_told_is_the_same_with_no_records_and_with_fifty() {
    let fixture = Fixture::new();
    let told = [
        request(
            "initialize",
            &json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "1"},
            }),
        ),
        request("tools/list", &json!({})),
    ];
    let with_none = fixture.replies(&told);
    assert!(with_none[1].contains(TOOL), "{}", with_none[1]);
    fixture.holds_fifty(|number| closed(&format!("Lantern {number}"), "It did not help."));
    assert!(fixture.says("lantern").contains("45 more matched."));
    assert_eq!(
        fixture.replies(&told),
        with_none,
        "Leave experiments out of the tool's description and the ground rules: every session pays for those, and {TOOL} answers the one that asks"
    );
}

#[test]
fn fifty_matches_give_five_entries_a_count_of_the_rest_and_an_answer_under_the_cap() {
    let fixture = Fixture::new();
    let long = vec!["überlänge"; 119].join(" ");
    for finding in ["It did not help.", &long] {
        fixture.holds_fifty(|number| {
            let findings = vec![format!("{finding} {number}"); 6].join("\", \"");
            closed(&format!("Lantern {number}"), &findings)
        });
        let answer = fixture.says("lantern");
        let shown = entries(&answer);
        assert_eq!(shown.len(), 5, "{answer}");
        for (entry, number) in shown.iter().zip(1..) {
            let title = format!("Lantern {number} (E-00{number})\n");
            assert!(entry.starts_with(&title), "{entry}");
            assert!(entry.contains("\nOutcome: refuted\nFinding: "), "{entry}");
            let cut = format!("`experiment show E-00{number}` prints the rest.");
            assert_eq!(entry.ends_with(&cut), finding == long, "{entry}");
        }
        let ending = answer.rsplit("\n\n").next().unwrap();
        assert!(ending.starts_with("45 more matched."), "{ending}");
        assert!(ending.contains("`experiment show`"), "{ending}");
        assert!(answer.len() <= ANSWER_MAX_BYTES, "{} bytes", answer.len());
    }
}

#[test]
fn an_open_or_reopened_experiment_is_unfinished_and_has_no_findings() {
    let fixture = Fixture::new();
    let open = "status = \"open\"\nquestion = \"Does a lantern help?\"\n";
    fixture.holds(1, &format!("name = \"Never closed\"\n{open}"));
    fixture.holds(
        2,
        &format!(
            r#"name = "Reopened"
{open}
[[earlier_closings]]
outcome = "refuted"
learned = ["A doubted lantern result."]
uncertain = "nothing"
next = "nothing"
reopening_evidence = "a new count"
"#
        ),
    );
    let answer = fixture.says("lantern");
    let [never_closed, reopened] = entries(&answer)[..] else {
        panic!("{answer}");
    };
    assert_eq!(
        never_closed,
        "Never closed (E-001)\nQuestion: Does a lantern help?\nStatus: open, unfinished"
    );
    assert!(
        reopened.contains("Status: open, unfinished\n"),
        "{reopened}"
    );
    assert!(reopened.contains("reopened, which put"), "{reopened}");
    assert!(!answer.contains("Finding: "), "{answer}");
    assert!(!answer.contains("doubted lantern"), "{answer}");
}

#[test]
fn a_replaced_experiment_names_the_one_that_replaced_it() {
    let fixture = Fixture::new();
    fixture.holds(1, &closed("Lantern", "It did not help."));
    fixture.holds(
        2,
        "name = \"Two at once\"\nstatus = \"open\"\nquestion = \"Do two help?\"\nparent = { id = \"E-001\", relation = \"replaces\" }\n",
    );
    let answer = fixture.says("lantern");
    assert!(
        answer.contains("\nReplaced by: Two at once (E-002)\n"),
        "{answer}"
    );
}

#[test]
fn a_blank_or_missing_subject_and_an_unreadable_record_are_refused_by_name() {
    let fixture = Fixture::new();
    for (arguments, says) in [
        (json!({"about": " "}), "blank"),
        (json!({}), "about"),
        (json!({"about": "lantern", "limit": 9}), "limit"),
    ] {
        let refused = fixture.refuses(&arguments);
        assert!(refused.contains(says), "{arguments}: {refused}");
    }
    fixture.holds(1, "name = 3\n");
    let refused = fixture.refuses(&json!({"about": "lantern"}));
    assert!(refused.contains("E-001.toml"), "{refused}");
}
