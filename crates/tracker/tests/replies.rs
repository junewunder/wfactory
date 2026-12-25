#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;
use tracker::{
    Cursor, Due, Messages, NewQuestion, QuestionId, QuestionOption, QuestionRef, Replies,
    Resolution, Tracker, UnitId, replies_read_up_to, take_replies,
};
use uuid::Uuid;

type Fields = BTreeMap<String, String>;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<(String, Fields)>>>);

struct FieldVisitor<'a>(&'a mut Fields);

impl Visit for FieldVisitor<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }
}

impl<S: tracing::Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let mut fields = Fields::new();
        event.record(&mut FieldVisitor(&mut fields));
        let name = event.metadata().name().to_owned();
        self.0.lock().unwrap().push((name, fields));
    }
}

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

struct Factory {
    _dir: tempfile::TempDir,
    store: Store,
}

impl Factory {
    fn new() -> Factory {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        Factory { _dir: dir, store }
    }

    fn asks(&mut self, title: &str, blocks: &[UnitId]) -> QuestionId {
        let option = |key: &str| QuestionOption {
            key: key.to_owned(),
            label: format!("{key} ones"),
            changes: String::from("the names"),
        };
        let question = NewQuestion {
            title,
            options: &[option("short"), option("long")],
            blocks,
            ..NewQuestion::default()
        };
        Tracker::new(&mut self.store)
            .add_question(&question, at(0))
            .unwrap()
            .id
    }

    fn sends_all(&mut self) -> Vec<Vec<String>> {
        let now = at(0) + tracker::SETTLED_AFTER + SignedDuration::from_secs(1);
        let news = tracker::news(self.store.sql().unwrap(), Cursor::START, now, "").unwrap();
        let mut messages = Messages::new(&mut self.store);
        messages.record(&news.items, news.cursor, now).unwrap();
        let mut offered = Vec::new();
        while let Some(sent) = messages.send_next("toy", Due::All, now).unwrap() {
            let options = sent.message.options.into_iter();
            offered.push(options.map(|option| option.reply.unwrap()).collect());
            messages.answered(sent.id, &Ok(()), now).unwrap();
        }
        offered
    }

    fn hears(&mut self, text: &str) -> Option<Fields> {
        let capture = Capture::default();
        let replies = Replies {
            texts: vec![text.to_owned()],
            read_up_to: None,
        };
        test_log::captured_by(capture.clone(), || {
            take_replies(&mut self.store, &replies, at(100)).unwrap();
        });
        let logged = capture.0.lock().unwrap();
        logged
            .iter()
            .find(|(name, _)| name == "reply.refused")
            .map(|(_, fields)| fields.clone())
    }

    fn settled(&mut self, question: QuestionId) -> Option<Resolution> {
        Tracker::new(&mut self.store)
            .question(&QuestionRef::Id(question))
            .unwrap()
            .0
            .resolution
    }

    fn claims(&mut self) -> Option<UnitId> {
        Tracker::new(&mut self.store)
            .claim("lane-1", SignedDuration::from_hours(1), at(101))
            .unwrap()
            .ok()
            .map(|claim| claim.unit.id)
    }
}

#[test]
fn a_reply_that_a_message_offers_answers_as_the_owner_and_the_waiting_unit_can_be_claimed() {
    let mut factory = Factory::new();
    let unit = Tracker::new(&mut factory.store)
        .add("Name the maps", "", "unit", at(0))
        .unwrap();
    let question = factory.asks("Which names?", &[unit]);
    let offered = factory.sends_all();
    assert_eq!(factory.claims(), None);
    assert_eq!(factory.hears(&offered[0][1]), None);
    let Some(Resolution::Answered { chosen, note, .. }) = factory.settled(question) else {
        panic!("the question is still open");
    };
    assert_eq!(chosen.as_deref(), Some("long"));
    assert_eq!(note, "answered from message 1, with one of its buttons");
    let by: String = factory
        .store
        .sql()
        .unwrap()
        .query_row(
            "SELECT actor FROM transition WHERE machine = 'question'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(by, tracker::OWNER_ACTOR);
    assert_eq!(factory.claims(), Some(unit));
}

#[test]
fn a_reply_with_another_code_question_or_option_changes_nothing_and_is_logged_without_its_code() {
    let mut factory = Factory::new();
    let names = factory.asks("Which names?", &[]);
    let colours = factory.asks("Which colours?", &[]);
    let offered = factory.sends_all();
    let code = offered[0][0].rsplit(' ').next().unwrap().to_owned();
    let codes_of_the_other = offered[1][0].rsplit(' ').next().unwrap();
    assert_ne!(code, codes_of_the_other);
    for (text, why) in [
        (
            format!("answer {names} short {}", "0".repeat(32)),
            "made for no message",
        ),
        (
            format!("answer {names} short {codes_of_the_other}"),
            "for another question",
        ),
        (
            format!("answer {colours} short {code}"),
            "for another question",
        ),
        (
            format!("answer {names} huge {code}"),
            "does not offer that option",
        ),
        (format!("answer {names} short"), "not what a button"),
        (format!("answer {names} short a"), "not what a button"),
        (format!("requeue {names} short {code}"), "not what a button"),
        (String::new(), "not what a button"),
    ] {
        let logged = factory.hears(&text).unwrap();
        assert!(logged["why"].contains(why), "{text}: {logged:?}");
        assert!(!format!("{logged:?}").contains(&code), "{logged:?}");
        for question in [names, colours] {
            assert_eq!(factory.settled(question), None, "{text}");
        }
    }
}

#[test]
fn a_code_counts_once_and_never_over_an_answer_given_at_the_terminal() {
    let mut factory = Factory::new();
    let pressed = factory.asks("Which names?", &[]);
    let at_the_terminal = factory.asks("Which colours?", &[]);
    let offered = factory.sends_all();
    assert_eq!(factory.hears(&offered[0][0]), None);
    Tracker::new(&mut factory.store)
        .answer(
            &QuestionRef::Id(at_the_terminal),
            Some("long"),
            "they fit",
            at(50),
        )
        .unwrap();
    for (question, replies) in [(pressed, &offered[0]), (at_the_terminal, &offered[1])] {
        let before = factory.settled(question);
        assert!(before.is_some());
        for reply in replies {
            let logged = factory.hears(reply).unwrap();
            assert!(logged["why"].contains("settled before"), "{logged:?}");
            assert_eq!(factory.settled(question), before);
        }
    }
}

#[test]
fn the_place_replies_were_read_up_to_is_kept_and_no_reply_leaves_it() {
    let mut factory = Factory::new();
    let mut takes = |read_up_to: Option<&str>| {
        let replies = Replies {
            texts: Vec::new(),
            read_up_to: read_up_to.map(str::to_owned),
        };
        take_replies(&mut factory.store, &replies, at(1)).unwrap();
        replies_read_up_to(factory.store.sql().unwrap()).unwrap()
    };
    assert_eq!(takes(None), None);
    assert_eq!(takes(Some("m7")).as_deref(), Some("m7"));
    assert_eq!(takes(None).as_deref(), Some("m7"));
}
