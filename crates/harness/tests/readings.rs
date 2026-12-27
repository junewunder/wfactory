#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;

use serde_json::{Value, json};
use support::github::GitHub;
use support::runner::Runner;
use support::{issue, succeeds};

const LANE: [&str; 6] = ["lane", "--name", "r", "--kind", "readings", "--until-empty"];
const ASKS_THREE: [&str; 4] = ["reading", "42", "--readers", "3"];
const READERS: [usize; 3] = [1, 2, 3];

struct Rehearsal {
    github: GitHub,
    origin_before: String,
}

impl Rehearsal {
    fn whose_readers(also: &str) -> Rehearsal {
        let github = GitHub::with_a_ready_issue();
        let world = &github.world;
        std::fs::create_dir(world.at("inputs")).unwrap();
        let answer = answer_of("$reader").to_string().replace('"', "\\\"");
        world.workers_edit_by(&format!(
            r#"reader=$(($(ls '{prompts}' | wc -l) + 1))
grep -r '' . --exclude-dir=.git > '{inputs}'/"$reader"
report="{answer}"
{also}"#,
            prompts = world.at("prompts").display(),
            inputs = world.at("inputs").display(),
        ));
        let origin_before = world.origin_refs();
        Rehearsal {
            github,
            origin_before,
        }
    }

    fn queues_it(&self) {
        succeeds(self.github.runs(&ASKS_THREE));
    }

    fn works_it(&self) {
        self.queues_it();
        succeeds(self.github.runs(&LANE));
    }

    fn folder(&self) -> PathBuf {
        self.github.world.at("state").join("readings/unit-1")
    }

    fn readings(&self) -> Vec<Value> {
        READERS
            .map(|reader| {
                let path = self.folder().join(format!("reader-{reader}.json"));
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
            })
            .into()
    }

    fn kept_files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.folder())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort_unstable();
        names
    }

    fn keeps_a_reading_of_each_reader_and_one_reference(&self) {
        assert_eq!(
            self.kept_files(),
            [
                "reader-1.json",
                "reader-2.json",
                "reader-3.json",
                "reference.md"
            ]
        );
        for (reader, kept) in READERS.iter().zip(self.readings()) {
            assert_eq!(kept["reader"], json!(reader));
            assert_eq!(kept["reading"], answer_of(&reader.to_string()), "{kept:#}");
            assert_eq!(kept.get("invalid"), None, "{kept:#}");
        }
        let reference = std::fs::read_to_string(self.folder().join("reference.md")).unwrap();
        assert!(reference.contains("> Greet the reader."), "{reference}");
    }

    fn finished_with_nothing_landed(&self, note: &str) {
        let units = self.github.units();
        assert_eq!(units.len(), 1, "{units:#?}");
        let unit = self.github.unit();
        let ended = unit["transitions"].as_array().unwrap().last().unwrap();
        assert_eq!(ended["to"], "done", "{unit:#}");
        let said = ended["note"].as_str().unwrap();
        assert!(said.contains(note), "{said}");
        let world = &self.github.world;
        assert_eq!(world.origin_refs(), self.origin_before);
        assert_eq!(self.github.steps(), ["work"; 3], "{:#?}", world.calls());
        let wrote = |call: &String| {
            let reads = [
                "issue view ",
                "issue list ",
                "api graphql ",
                "api repos/o/r/issues?",
            ];
            call != "api repos/o/r/collaborators/keeper/permission"
                && !reads.iter().any(|read| call.starts_with(read))
        };
        assert!(!world.gh_calls().iter().any(wrote), "{:#?}", world.calls());
    }

    fn no_reader_saw_what_another_understood(&self) {
        let prompts = self.github.world.prompts();
        assert_eq!(prompts.len(), READERS.len());
        for (reader, (_, prompt)) in READERS.iter().zip(&prompts) {
            let inputs = self.github.world.at("inputs").join(reader.to_string());
            let inputs = std::fs::read_to_string(inputs).unwrap();
            assert!(inputs.contains("Greet the reader."), "{inputs}");
            for other in READERS {
                let mark = outcome_of(&other.to_string());
                assert!(!prompt.contains(&mark), "{reader} was told of {other}");
                assert!(!inputs.contains(&mark), "{reader} was handed {other}'s");
            }
        }
        assert_eq!(prompts[0], prompts[1], "Tell every reader the same");
        assert_eq!(prompts[1], prompts[2], "Tell every reader the same");
    }

    fn sessions_ended_in_the_span_of_each_reader(&self) -> Vec<Vec<Value>> {
        logdb::Reader::open(&wf::log_path(&self.github.world.at("state")), None)
            .unwrap()
            .query(
                "SELECT json_extract(reading.fields, '$.reader'), count(*), count(DISTINCT json_extract(ended.fields, '$.session'))
                 FROM span AS reading
                 JOIN span AS step ON step.parent = reading.id
                 JOIN event AS ended ON ended.span = step.id AND ended.name = 'session.ended'
                 WHERE reading.name = 'reading'
                 GROUP BY reading.id ORDER BY reading.id",
            )
            .unwrap()
            .rows
    }

    fn asked_each_reader_in_a_session_of_its_own(&self) {
        assert_eq!(
            self.sessions_ended_in_the_span_of_each_reader(),
            READERS.map(|reader| vec![json!(reader), json!(1), json!(1)])
        );
        let mut sessions: Vec<String> = self
            .readings()
            .iter()
            .map(|kept| kept["session"].as_str().unwrap().to_owned())
            .collect();
        sessions.sort_unstable();
        sessions.dedup();
        assert_eq!(sessions.len(), READERS.len(), "{sessions:?}");
    }
}

fn outcome_of(reader: &str) -> String {
    format!("What reader {reader} understood.")
}

fn answer_of(reader: &str) -> Value {
    json!({
        "outcome": outcome_of(reader),
        "scope": {"in": ["the greeting"], "out": []},
        "decisions": [{"question": "Which greeting?", "whose": "owner"}],
        "proof": ["The page greets."]
    })
}

#[test]
fn three_fresh_readers_leave_three_readings_and_a_reference_and_nothing_is_pushed() {
    let rehearsal = Rehearsal::whose_readers("");
    rehearsal.works_it();
    rehearsal.keeps_a_reading_of_each_reader_and_one_reference();
    rehearsal.finished_with_nothing_landed("3 of 3 fresh readers left a reading of Say hello");
    rehearsal.no_reader_saw_what_another_understood();
    rehearsal.asked_each_reader_in_a_session_of_its_own();
}

#[test]
fn a_reader_that_changes_a_file_leaves_an_invalid_reading_and_nothing_for_the_next_one() {
    let rehearsal = Rehearsal::whose_readers(
        r#"if [ "$reader" = 2 ]; then
  echo "$report" > notes.txt
  echo "$report" >> .wf-gathered/assignment.json
fi"#,
    );
    rehearsal.works_it();
    let readings = rehearsal.readings();
    for at in [0, 2] {
        assert!(readings[at]["reading"].is_object(), "{:#}", readings[at]);
    }
    let invalid = &readings[1];
    assert_eq!(invalid.get("reading"), None, "{invalid:#}");
    let why = invalid["invalid"].as_str().unwrap();
    for changed in ["notes.txt", ".wf-gathered/assignment.json"] {
        assert!(why.contains(changed), "{why}");
    }
    assert!(invalid["answer"].is_string(), "{invalid:#}");
    rehearsal.finished_with_nothing_landed("2 of 3 fresh readers left a reading");
    rehearsal.no_reader_saw_what_another_understood();
}

#[test]
fn a_lane_killed_at_the_second_reader_asks_nobody_twice_and_loses_no_reading() {
    let rehearsal = Rehearsal::whose_readers(concat!(
        r#"if [ "$reader" = 2 ]; then
  touch "$(dirname "$WF_STATE_DIR")/second"
  "#,
        test_services::wait_in_sh!(until r#"[ -f "$(dirname "$WF_STATE_DIR")/go" ]"#, "the test to let the second reader go on"),
        "\nfi"
    ));
    let world = &rehearsal.github.world;
    rehearsal.queues_it();
    let mut lane = Runner::starts(rehearsal.github.runs(&LANE));
    lane.wait_until("the second reader began", || world.at("second").exists());
    lane.dies_with_its_lane();
    std::fs::write(world.at("go"), "").unwrap();
    succeeds(rehearsal.github.runs(&LANE));
    rehearsal.keeps_a_reading_of_each_reader_and_one_reference();
    rehearsal.finished_with_nothing_landed("3 of 3 fresh readers");
}

#[test]
fn a_reading_waits_for_a_lane_of_its_own_kind() {
    let rehearsal = Rehearsal::whose_readers("");
    let github = &rehearsal.github;
    github.shows_the_issue(issue(), &[]);
    rehearsal.queues_it();
    succeeds(github.runs(&["lane", "--name", "t", "--until-empty"]));
    assert_eq!(github.unit()["unit"]["state"], "queued");
    assert_eq!(github.units()[0]["kind"], "reading");
    assert_eq!(github.steps(), [""; 0], "{:#?}", github.world.calls());
}

#[test]
fn inside_a_units_session_no_reading_is_queued() {
    let rehearsal = Rehearsal::whose_readers("");
    let mut asks = rehearsal.github.runs(&ASKS_THREE);
    let refused = asks.env("WF_UNIT", "7").output().unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    let why = String::from_utf8(refused.stderr).unwrap();
    assert!(why.contains("ask the operator to run it"), "{why}");
    assert_eq!(rehearsal.github.units(), [] as [Value; 0]);
}
