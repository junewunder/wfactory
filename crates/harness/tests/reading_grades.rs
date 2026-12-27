#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};
use support::github::GitHub;
use support::runner::Runner;
use support::{answers, succeeds};

const LANE: [&str; 6] = ["lane", "--name", "r", "--kind", "readings", "--until-empty"];
const ASKS: [&str; 4] = ["reading", "42", "--readers", "4"];
const GRADE: [&str; 3] = ["reading", "grade", "1"];
const SHOW: [&str; 3] = ["reading", "show", "1"];
const MARKS: [&str; 4] = ["amber", "brisk", "cedar", "dusty"];
const INVALID: &str = "brisk";
const VALID: [&str; 3] = ["amber", "cedar", "dusty"];
const COUNTS: &str = "Say hello (#42)
outcome: 1 agreed, 1 contradicted, 1 added
scope.in: 3 agreed, 0 contradicted, 0 added
scope.out: 1 agreed, 2 contradicted, 0 added
decisions: 2 agreed, 0 contradicted, 1 added
proof: 0 agreed, 0 contradicted, 3 added
";

struct Rehearsal {
    github: GitHub,
}

impl Rehearsal {
    fn whose_graders(also: &str) -> Rehearsal {
        let github = GitHub::with_a_ready_issue();
        let world = &github.world;
        for made in ["inputs", "answers"] {
            std::fs::create_dir(world.at(made)).unwrap();
        }
        let keeps = |name: &str, answer: &Value| {
            std::fs::write(world.at("answers").join(name), answer.to_string()).unwrap();
        };
        for (at, mark) in MARKS.iter().enumerate() {
            keeps(&format!("reading-{}", at + 1), &reading_of(mark));
        }
        for mark in VALID {
            keeps(&format!("grade-{mark}"), &grade_of(mark));
        }
        world.workers_edit_by(&format!(
            r#"world='{world}'
if [ -f .wf-gathered/reading.json ]; then
  mark=$(sed -n 's/.*greets in \([a-z]*\)\..*/\1/p' .wf-gathered/reading.json)
  echo "$mark" >> "$world/order"
  grader=$(wc -l < "$world/order")
  cp -r .wf-gathered "$world/inputs/$grader"
  ls > "$world/inputs/$grader/beside"
  report=$(cat "$world/answers/grade-$mark")
{also}
else
  reader=$(($(ls "$world/prompts" | wc -l) + 1))
  report=$(cat "$world/answers/reading-$reader")
  if [ "$reader" = 2 ]; then echo note > notes.txt; fi
fi"#,
            world = world.at("").display(),
        ));
        Rehearsal { github }
    }

    fn with_its_readings(self) -> Rehearsal {
        succeeds(self.github.runs(&ASKS));
        succeeds(self.github.runs(&LANE));
        self
    }

    fn is_graded(&self) {
        succeeds(self.github.runs(&GRADE));
        succeeds(self.github.runs(&LANE));
    }

    fn folder(&self) -> PathBuf {
        self.github.world.at("state").join("readings/unit-1")
    }

    fn kept(&self, starts: &str) -> BTreeMap<String, String> {
        std::fs::read_dir(self.folder())
            .unwrap()
            .map(|entry| entry.unwrap())
            .map(|entry| (entry.file_name().into_string().unwrap(), entry.path()))
            .filter(|(name, _)| name.starts_with(starts))
            .map(|(name, path)| (name, std::fs::read_to_string(path).unwrap()))
            .collect()
    }

    fn order(&self) -> Vec<String> {
        std::fs::read_to_string(self.github.world.at("order"))
            .unwrap()
            .lines()
            .map(String::from)
            .collect()
    }

    fn shown(&self) -> String {
        String::from_utf8(succeeds(self.github.runs(&SHOW)).stdout).unwrap()
    }

    fn refuses(&self, args: &[&str], unit: Option<&str>, why: &str) {
        let units = self.github.units().len();
        let mut command = self.github.runs(args);
        if let Some(unit) = unit {
            command.env("WF_UNIT", unit);
        }
        let refused = command.output().unwrap();
        assert!(!refused.status.success(), "{refused:?}");
        let said = String::from_utf8(refused.stderr).unwrap();
        assert!(said.contains(why), "{said}");
        assert_eq!(self.github.units().len(), units);
    }

    fn keeps_the_scripted_grade_of_each_valid_reading(&self) {
        let grades = self.kept("grade-");
        let names: Vec<&str> = grades.keys().map(String::as_str).collect();
        assert_eq!(names, ["grade-1.json", "grade-3.json", "grade-4.json"]);
        for (mark, text) in VALID.iter().zip(grades.values()) {
            let kept: Value = serde_json::from_str(text).unwrap();
            assert_eq!(kept["grade"], grade_of(mark), "{kept:#}");
            assert_eq!(kept["unit"], json!(2), "{kept:#}");
        }
    }

    fn each_grader_was_handed_one_reading_and_nothing_that_tells_whose(&self) {
        let reference = &self.kept("reference")["reference.md"];
        let order = self.order();
        let mut graded = order.clone();
        graded.sort_unstable();
        assert_eq!(graded, VALID, "Grade each valid reading in one session");
        for (at, mark) in order.iter().enumerate() {
            let inputs = self.github.world.at("inputs").join((at + 1).to_string());
            let read = |name: &str| std::fs::read_to_string(inputs.join(name)).unwrap();
            let mut names: Vec<String> = std::fs::read_dir(&inputs)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort_unstable();
            assert_eq!(
                names,
                [".gitignore", "beside", "reading.json", "reference.md"]
            );
            let handed: Value = serde_json::from_str(&read("reading.json")).unwrap();
            assert_eq!(handed, reading_of(mark));
            assert_eq!(&read("reference.md"), reference);
            assert_eq!(read("beside"), "", "{mark}'s grader met another's files");
        }
        let prompts = self.github.world.prompts().split_off(MARKS.len());
        assert_eq!(prompts.len(), VALID.len());
        for (_, prompt) in &prompts {
            assert_eq!(prompt, &prompts[0].1, "Tell every grader the same");
            for told in MARKS.iter().chain(&["reader-", "grade-1", "unit-1"]) {
                assert!(!prompt.contains(told), "{told}: {prompt}");
            }
        }
    }
}

fn reading_of(mark: &str) -> Value {
    json!({
        "outcome": format!("The page greets in {mark}."),
        "scope": {"in": ["the greeting"], "out": []},
        "decisions": [{"question": "Which greeting?", "whose": "owner"}],
        "proof": ["The page greets."]
    })
}

fn grade_of(mark: &str) -> Value {
    let [outcome, outside, decisions] = match mark {
        "amber" => ["agrees", "agrees", "agrees"],
        "cedar" => ["contradicts", "contradicts", "adds"],
        _ => ["adds", "contradicts", "agrees"],
    };
    json!({
        "outcome": {"verdict": outcome, "words": format!("in {mark}")},
        "scope.in": {"verdict": "agrees", "words": "the greeting"},
        "scope.out": {"verdict": outside, "words": ""},
        "decisions": {"verdict": decisions, "words": "Which greeting?"},
        "proof": {"verdict": "adds", "words": "page greets"}
    })
}

#[test]
fn three_readings_get_three_grades_and_the_counts_match_with_the_invalid_one_skipped() {
    let rehearsal = Rehearsal::whose_graders("").with_its_readings();
    let readings = rehearsal.kept("reader-");
    assert!(readings["reader-2.json"].contains("notes.txt"));
    assert!(readings["reader-2.json"].contains(INVALID));
    assert!(
        rehearsal
            .shown()
            .ends_with("readings: 0 graded, 1 invalid, 3 not graded\n")
    );
    rehearsal.is_graded();
    rehearsal.keeps_the_scripted_grade_of_each_valid_reading();
    rehearsal.each_grader_was_handed_one_reading_and_nothing_that_tells_whose();
    assert_eq!(
        rehearsal.shown(),
        format!("{COUNTS}readings: 3 graded, 1 invalid\n")
    );
    assert_eq!(rehearsal.kept("reader-"), readings);
    let told = answers(rehearsal.github.runs(&["--json", "reading", "show", "1"]));
    assert_eq!(told["issue"], "Say hello (#42)");
    assert_eq!(
        told["parts"][0],
        json!({"part": "outcome", "agreed": 1, "contradicted": 1, "added": 1})
    );
    assert!(told["invalid"]["2"].as_str().unwrap().contains("notes.txt"));
}

#[test]
fn a_lane_killed_at_the_second_grader_goes_on_from_its_record_and_asks_nobody_twice() {
    let uninterrupted = Rehearsal::whose_graders("").with_its_readings();
    let killed = Rehearsal::whose_graders(
        concat!(r#"if [ "$grader" = 2 ]; then
  touch "$world/second"
  "#, test_services::wait_in_sh!(until r#"[ -f "$world/go" ]"#, "the test to let the second grader go on"), "\nfi"),
    )
    .with_its_readings();
    uninterrupted.is_graded();
    let world = &killed.github.world;
    succeeds(killed.github.runs(&GRADE));
    let mut lane = Runner::starts(killed.github.runs(&LANE));
    lane.wait_until("the second grader began", || world.at("second").exists());
    lane.dies_with_its_lane();
    let readings = killed.kept("reader-");
    for name in readings.keys() {
        std::fs::remove_file(killed.folder().join(name)).unwrap();
    }
    std::fs::write(world.at("go"), "").unwrap();
    succeeds(killed.github.runs(&LANE));
    for (name, text) in &readings {
        std::fs::write(killed.folder().join(name), text).unwrap();
    }
    assert_eq!(killed.order(), uninterrupted.order());
    killed.keeps_the_scripted_grade_of_each_valid_reading();
    killed.each_grader_was_handed_one_reading_and_nothing_that_tells_whose();
    assert_eq!(killed.shown(), uninterrupted.shown());
}

#[test]
fn a_grader_that_changes_a_file_leaves_an_invalid_grade_and_nothing_for_the_next_one() {
    let rehearsal = Rehearsal::whose_graders(
        r#"if [ "$grader" = 1 ]; then
  echo "$report" > notes.txt
  echo "$report" >> .wf-gathered/reference.md
fi"#,
    )
    .with_its_readings();
    rehearsal.is_graded();
    rehearsal.each_grader_was_handed_one_reading_and_nothing_that_tells_whose();
    let shown = rehearsal.shown();
    assert!(
        shown.ends_with("readings: 2 graded, 1 invalid, 1 with an invalid grade\n"),
        "{shown}"
    );
    let grades = rehearsal.kept("grade-");
    let invalid: Vec<&String> = grades
        .values()
        .filter(|text| text.contains("\"invalid\""))
        .collect();
    assert_eq!(invalid.len(), 1, "{grades:#?}");
    for changed in ["notes.txt", ".wf-gathered/reference.md"] {
        assert!(invalid[0].contains(changed), "{}", invalid[0]);
    }
}

#[test]
fn grading_is_queued_once_for_finished_readings_and_never_from_inside_a_session() {
    let rehearsal = Rehearsal::whose_graders("");
    succeeds(rehearsal.github.runs(&ASKS));
    rehearsal.refuses(&GRADE, None, "is queued: its readings are all kept once");
    succeeds(rehearsal.github.runs(&LANE));
    rehearsal.refuses(&GRADE, Some("7"), "ask the operator to run it");
    succeeds(rehearsal.github.runs(&GRADE));
    rehearsal.refuses(&GRADE, None, "already grades them and is queued");
    rehearsal.refuses(&["reading", "grade", "2"], None, "keeps no readings");
    let graded = &rehearsal.github.units()[1];
    assert_eq!(graded["kind"], "reading-grade");
    assert_eq!(graded["title"], "Grade the readings of Say hello (#42)");
}
