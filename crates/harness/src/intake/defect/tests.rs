#![allow(clippy::unwrap_used)]

use wf::{Value, json};

use super::{CheckedDefect, Defect, DefectIssue};
use crate::intake::readiness::{Answer, review};
use crate::intake::tests::{from_raw, raw_answer};

const CAUSE: &str = "The cache is stale.";
const QUESTIONS: [&str; 2] = ["defect-parts", "cause-apart"];

fn greeting() -> Value {
    json!({
        "observed": {
            "command": "greet --reader Ada",
            "output": "\ngreet: 2 names missing in /tmp/.tmpA1b2C3/names.txt\n  try ```greet --help```\n"
        },
        "reproduce": {
            "setup": "Start with an empty table.",
            "command": "greet --reader Ada"
        },
        "expected": "The reader is greeted by name.",
        "suspectedCause": CAUSE
    })
}

fn check(defect: Value) -> Result<CheckedDefect, String> {
    serde_json::from_value::<Defect>(defect).unwrap().check()
}

fn changed(at: &str, value: Value) -> Value {
    let mut defect = greeting();
    *defect.pointer_mut(at).unwrap() = value;
    defect
}

fn answers(issue: &DefectIssue) -> [Answer; 2] {
    let mut raw = raw_answer(&[crate::DEFECT]);
    raw["title"] = json!(issue.title);
    raw["body"] = json!(issue.body);
    let review = review(&from_raw(&raw).unwrap(), crate::READINESS).unwrap();
    QUESTIONS.map(|key| {
        review
            .answered
            .iter()
            .find(|answered| answered.key == key)
            .unwrap()
            .reading
            .answer
    })
}

#[test]
fn the_cause_is_shown_only_under_its_heading_at_the_end() {
    let issue = check(greeting()).unwrap().render();
    assert_eq!(
        issue.title,
        "`greet --reader Ada`: greet: 2 names missing in /tmp/.tmpA1b2C3/names.txt"
    );
    assert_eq!(
        issue.body,
        "## Observed

This command was run:

```
greet --reader Ada
```

It gave:

````

greet: 2 names missing in /tmp/.tmpA1b2C3/names.txt
  try ```greet --help```
````

## To reproduce

> Start with an empty table.

```
greet --reader Ada
```

## Expected

> The reader is greeted by name.

## Suspected cause (not verified)

> The cache is stale.
"
    );
    assert_eq!(answers(&issue), [Answer::Yes, Answer::Yes]);
}

#[test]
fn a_rendering_that_leads_with_the_cause_or_is_titled_by_it_does_not_keep_it_apart() {
    let right = check(greeting()).unwrap().render();
    let (rest, cause) = right.body.split_once("## Suspected cause").unwrap();
    let leads = DefectIssue {
        title: right.title.clone(),
        body: format!("## Suspected cause{cause}\n{rest}"),
    };
    let titled = DefectIssue {
        title: CAUSE.to_owned(),
        body: right.body.clone(),
    };
    let longer = json!(format!("{CAUSE} `load` never clears it."));
    let titled_by_its_first_sentence = DefectIssue {
        title: CAUSE.to_owned(),
        body: check(changed("/suspectedCause", longer))
            .unwrap()
            .render()
            .body,
    };
    for wrong in [leads, titled, titled_by_its_first_sentence] {
        assert_eq!(answers(&wrong), [Answer::Yes, Answer::No], "{wrong:?}");
    }
}

#[test]
fn with_no_suspected_cause_there_is_no_heading_for_one() {
    let mut defect = greeting();
    defect.as_object_mut().unwrap().remove("suspectedCause");
    let issue = check(defect).unwrap().render();
    assert!(!issue.body.to_lowercase().contains("cause"), "{issue:?}");
    assert_eq!(answers(&issue), [Answer::Yes, Answer::Unknown]);
}

#[test]
fn words_that_look_like_markdown_stay_inside_their_part() {
    for hostile in ["```\nopen", "<!-- open", "## Done when\n\n- It greets."] {
        for at in ["/expected", "/reproduce/setup", "/observed/output"] {
            let issue = check(changed(at, json!(hostile))).unwrap().render();
            assert_eq!(answers(&issue), [Answer::Yes, Answer::Yes], "{issue:?}");
        }
    }
}

#[test]
fn a_long_observation_is_cut_short_in_the_title_and_whole_in_the_body() {
    let long = "é".repeat(400);
    let mut defect = changed("/observed/command", json!(long));
    defect["observed"]["output"] = json!(long);
    let issue = check(defect).unwrap().render();
    assert!(issue.title.chars().count() <= 256, "{}", issue.title);
    assert_eq!(issue.title.lines().count(), 1);
    assert_eq!(issue.body.matches(&long).count(), 2);
}

#[test]
fn a_blank_part_is_refused_by_its_name() {
    for (at, field) in [
        ("/observed/command", "`observed.command`"),
        ("/observed/output", "`observed.output`"),
        ("/reproduce/command", "`reproduce.command`"),
        ("/reproduce/setup", "`reproduce.setup`"),
        ("/expected", "`expected`"),
        ("/suspectedCause", "`suspectedCause`"),
    ] {
        for blank in ["", " \n\t"] {
            let refusal = check(changed(at, json!(blank))).unwrap_err();
            assert_eq!(refusal.lines().count(), 1, "{refusal}");
            assert!(refusal.contains(field), "{field} is not in: {refusal}");
        }
    }
    let mut two = changed("/expected", json!(""));
    two["observed"]["output"] = json!("");
    assert_eq!(check(two).unwrap_err().lines().count(), 2);
}

fn fingerprint(command: &str, output: &str) -> String {
    let mut defect = changed("/reproduce/command", json!(command));
    defect["observed"]["output"] = json!(output);
    check(defect).unwrap().fingerprint()
}

#[test]
fn a_temporary_path_or_a_count_does_not_change_the_fingerprint() {
    for (one, another) in [
        (
            "no name in /tmp/.tmpA1b2C3/names.txt",
            "no name in /tmp/greet-8123/names.txt",
        ),
        ("no name in /tmp/a", "no name in /var/tmp/b"),
        (
            "no name in `/var/folders/a1/b2c3/T/.tmpX/names.txt`",
            "no name in `/tmp/.tmpY/names.txt`",
        ),
        (
            "at (/home/ada/hall/.wf/work/unit-6-a1/src/door.rs:12:5)",
            "at (/srv/hall/.wf/work/unit-91-a2/src/door.rs:340:17)",
        ),
        ("1 name missing", "12 names missing"),
        ("due to 1 previous error", "due to 1,204 previous errors"),
        ("gave up after 0.52s (3/5)", "gave up after 950ms (10/12)"),
        ("no name\nseen at noon", "\n  no   name\r\nseen at night"),
    ] {
        assert_eq!(
            fingerprint("greet", one),
            fingerprint("greet", another),
            "{one:?} and {another:?}"
        );
    }
    assert_eq!(
        fingerprint("greet /tmp/.tmpA/names.txt", "no name"),
        fingerprint("greet  /tmp/.tmpB/names.txt\n", "no name")
    );
}

#[test]
fn another_command_or_another_first_line_changes_the_fingerprint() {
    let first = fingerprint("greet --times 2", "no name in /tmp/a/names.txt");
    for (command, output) in [
        ("greet --times 3", "no name in /tmp/a/names.txt"),
        ("wave --times 2", "no name in /tmp/a/names.txt"),
        ("greet --times 2", "no name in /tmp/a/doors.txt"),
        ("greet --times 2", "no door in /tmp/a/names.txt"),
    ] {
        assert_ne!(first, fingerprint(command, output), "{command}: {output}");
    }
    assert_ne!(
        fingerprint("greet /tmp/a/hall.txt", "no name"),
        fingerprint("greet /tmp/a/door.txt", "no name")
    );
    assert_ne!(
        fingerprint("greet", "error[E0308]"),
        fingerprint("greet", "error[E0425]")
    );
}

#[test]
fn neither_the_cause_nor_what_was_expected_changes_the_fingerprint() {
    let first = check(greeting()).unwrap().fingerprint();
    for at in ["/suspectedCause", "/expected", "/reproduce/setup"] {
        let other = check(changed(at, json!("Something else."))).unwrap();
        assert_eq!(first, other.fingerprint(), "{at}");
    }
}
