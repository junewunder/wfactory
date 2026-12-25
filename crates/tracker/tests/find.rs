#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::Timestamp;
use machines::unit::{Event, State};
use rusqlite::params;
use serde_json::{Value, json};
use store::Store;
use tracker::{
    Error, Found, NewQuestion, NewUnit, Place, QuestionOption, QuestionRef, Search, Subject,
    Tracker, UnitId,
};
use uuid::Uuid;

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

struct Factory {
    _dir: tempfile::TempDir,
    store: Store,
    units: i64,
}

impl Factory {
    fn new() -> Factory {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        Factory {
            _dir: dir,
            store,
            units: 0,
        }
    }

    fn unit(&mut self, title: &str, body: &str, key: Option<&str>) -> UnitId {
        self.units += 1;
        let new = NewUnit {
            title,
            body,
            kind: "unit",
            ..NewUnit::default()
        };
        let now = at(self.units);
        let mut tracker = Tracker::new(&mut self.store);
        match key {
            Some(key) => tracker.ensure(key, &new, now).unwrap().id(),
            None => tracker.add_unit(&new, now).unwrap(),
        }
    }

    fn step(&mut self, unit: UnitId, attempt: u32, kind: &str, result: &Value) {
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             SELECT ?1, ?2, count(*), ?3, '{}', 0 FROM effect",
            params![unit.0, attempt, kind],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?1, ended_at = 1 WHERE id = ?2",
            params![result.to_string(), sql.last_insert_rowid()],
        )
        .unwrap();
    }

    fn reports(&mut self, unit: UnitId, attempt: u32, report: &str) {
        let result = json!({"said": "done", "commit": "c0ffee", "report": report});
        self.step(unit, attempt, "session", &result);
    }

    fn renews(&mut self, unit: UnitId, note: &str) {
        let mut change = self.store.change().unwrap();
        change
            .transition(
                unit.0,
                State::Claimed,
                Event::Renew,
                "lane-1",
                note,
                json!({"attempt": 1}),
                at(100),
            )
            .unwrap();
        change.commit().unwrap();
    }

    fn search(&mut self, words: &str, only: Option<Place>) -> Search {
        Tracker::new(&mut self.store).find(words, only).unwrap()
    }

    fn find(&mut self, words: &str) -> Vec<Found> {
        self.search(words, None).found
    }

    fn units_with(&mut self, words: &str) -> Vec<Subject> {
        let found = self.find(words);
        found.into_iter().map(|found| found.subject).collect()
    }
}

#[test]
fn a_word_only_in_a_sessions_report_finds_its_unit_and_names_the_attempt() {
    let mut factory = Factory::new();
    let unit = factory.unit("Mend the gate", "It squeaks", None);
    factory.unit("Paint the shed", "", None);
    factory.reports(unit, 1, "Oiled it");
    factory.reports(unit, 2, "Swapped the hinge for a\nbrass one");
    let found = factory.find("Brass");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].subject, Subject::Unit(unit));
    assert_eq!(found[0].state, "queued");
    assert_eq!(found[0].shown.place, Place::Report);
    assert_eq!(found[0].shown.attempt, Some(2));
    assert_eq!(found[0].shown.to_string(), "session report, attempt 2");
    assert_eq!(found[0].text, "Swapped the hinge for a brass one");
}

#[test]
fn units_with_more_of_the_words_come_first_in_any_order_of_the_words_and_then_the_newer() {
    let mut factory = Factory::new();
    let apart = factory.unit("The hinge squeaks", "It is made of brass", None);
    let together = factory.unit("A hinge, in brass", "", None);
    let one = factory.unit("A brass bell", "brass brass", None);
    let newest = factory.unit("Hinges", "", None);
    let ranked = [together, apart, newest, one].map(Subject::Unit);
    assert_eq!(factory.units_with("brass hinge"), ranked);
    assert_eq!(factory.units_with("hinge brass"), ranked);
}

#[test]
fn a_word_in_ten_renewals_and_ten_repeated_steps_gives_one_line_with_the_count() {
    let mut factory = Factory::new();
    let unit = factory.unit("Mend the gate", "", None);
    for _ in 0..10 {
        factory.renews(unit, "still waiting for the hinge");
    }
    let found = factory.find("hinge");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].texts, 10);
    assert_eq!(found[0].shown.to_string(), "note of renew, attempt 1");
    for attempt in 1..=10 {
        factory.reports(unit, attempt, "the hinge is mended");
    }
    let found = factory.find("hinge");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].texts, 20);
    assert_eq!(found[0].shown.to_string(), "session report, attempt 10");
}

#[test]
fn each_place_is_searched_alone_when_it_is_the_only_one_asked_for() {
    let mut factory = Factory::new();
    let unit = factory.unit("wombat", "wombat", Some("wombat/1"));
    Tracker::new(&mut factory.store)
        .note(unit, "wombat", at(5))
        .unwrap();
    factory.reports(unit, 1, "wombat");
    factory.step(
        unit,
        1,
        "review",
        &json!({"reviewed": "fix", "findings": "wombat"}),
    );
    factory.step(
        unit,
        1,
        "check",
        &json!({"verdict": "fail", "findings": "wombat", "report": "wombat"}),
    );
    let question = NewQuestion {
        title: "Which wombat?",
        ..NewQuestion::default()
    };
    Tracker::new(&mut factory.store)
        .add_question(&question, at(6))
        .unwrap();
    for place in <Place as strum::IntoEnumIterator>::iter() {
        let search = factory.search("wombat", Some(place));
        assert_eq!(search.places, [place]);
        assert_eq!(search.found.len(), 1, "{place}");
        assert_eq!(search.found[0].texts, 1, "{place}");
        assert_eq!(search.found[0].shown.place, place);
    }
    let all = factory.find("wombat");
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].texts, 6, "the check's output is not searched");
}

#[test]
fn a_question_is_found_by_its_answer_and_its_options_and_says_how_it_stands() {
    let mut factory = Factory::new();
    let option = |key: &str, label: &str| QuestionOption {
        key: key.to_owned(),
        label: label.to_owned(),
        changes: String::from("the gate"),
    };
    let options = [option("brass", "Brass"), option("iron", "Iron")];
    let question = NewQuestion {
        title: "Which hinge?",
        name: Some("which-hinge"),
        options: &options,
        ..NewQuestion::default()
    };
    let mut tracker = Tracker::new(&mut factory.store);
    tracker.add_question(&question, at(1)).unwrap();
    let named = QuestionRef::Name(String::from("which-hinge"));
    let open = factory.find("iron");
    assert_eq!(open[0].subject, Subject::Question(named.clone()));
    assert_eq!(open[0].state, "open");
    assert_eq!(open[0].shown.to_string(), "question option");
    Tracker::new(&mut factory.store)
        .answer(&named, Some("brass"), "it never rusts", at(2))
        .unwrap();
    let answered = factory.find("rusts");
    assert_eq!(answered[0].state, "answered");
    assert_eq!(answered[0].shown.to_string(), "question answer");
}

#[test]
fn a_word_finds_longer_words_it_starts_and_a_short_one_only_itself() {
    let mut factory = Factory::new();
    let unit = factory.unit("Landing in ÉCLAIR_mode", "", None);
    for found in ["land", "in", "éclair", "mode"] {
        assert_eq!(factory.units_with(found), [Subject::Unit(unit)], "{found}");
    }
    for missed in ["anding", "la", "landings", "i"] {
        assert_eq!(factory.units_with(missed), [], "{missed}");
    }
}

#[test]
fn a_long_text_is_cut_around_the_first_word_that_matched() {
    let mut factory = Factory::new();
    let filler = "é filler ".repeat(100);
    factory.unit("Long", &format!("{filler}the wombat\n\tdug {filler}"), None);
    let text = factory.find("wombat")[0].text.clone();
    assert!(text.starts_with("…"), "{text}");
    assert!(text.contains("filler the wombat dug é"), "{text}");
    assert!(text.ends_with("…"), "{text}");
    assert!(text.chars().count() < 150, "{text}");
}

#[test]
fn a_search_that_finds_nothing_says_how_much_it_looked_through_and_one_with_no_word_is_refused() {
    let mut factory = Factory::new();
    factory.unit("Mend the gate", "", None);
    let search = factory.search("wombat", None);
    assert_eq!((search.units, search.questions), (1, 0));
    assert_eq!(search.found, []);
    let refused = Tracker::new(&mut factory.store).find("-- ?", None);
    assert!(
        matches!(refused, Err(Error::NoWordToFind(_))),
        "{refused:?}"
    );
}
