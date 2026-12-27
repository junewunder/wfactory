use tracker::{QuestionRef, Replies, Resolution, SETTLED_AFTER};

use super::*;
use crate::up::courier::{READS_REPLIES_EVERY, ReadsReplies};

type Asked = Arc<Mutex<Vec<(Timestamp, Option<String>)>>>;
type Topic = Arc<Mutex<Vec<String>>>;

fn reader_of(topic: &Topic) -> ReadsReplies {
    let topic = Arc::clone(topic);
    Arc::new(move |after| {
        let texts = topic.lock().unwrap();
        let seen = after.map_or(0, |after| after.parse().unwrap());
        Ok(Replies {
            texts: texts[seen..].to_vec(),
            read_up_to: Some(texts.len().to_string()),
        })
    })
}

impl Factory {
    fn asks_what_to_wait_for(&self) -> (QuestionRef, UnitId) {
        let option = |key: &str| QuestionOption {
            key: key.to_owned(),
            label: format!("{key} ones"),
            changes: String::from("the names"),
        };
        let now = self.clock.now();
        let mut store = self.store();
        let mut tracker = Tracker::new(&mut store);
        let unit = tracker.add("Name the maps", "", "unit", now).unwrap();
        let question = NewQuestion {
            title: "Which names?",
            options: &[option("short"), option("long")],
            blocks: &[unit],
            ..NewQuestion::default()
        };
        let question = tracker.add_question(&question, now).unwrap();
        (question.reference(), unit)
    }

    fn chosen(&self, question: &QuestionRef) -> Option<String> {
        let mut store = self.store();
        let (question, _) = Tracker::new(&mut store).question(question).unwrap();
        match question.resolution {
            Some(Resolution::Answered { chosen, .. }) => chosen,
            _ => None,
        }
    }
}

#[test]
fn a_reply_sent_while_no_keeper_runs_answers_once_the_next_one_does() {
    let factory = Factory::with_a_run(StopTime::Keep);
    let (tiers, topic) = (BTreeMap::new(), Topic::default());
    let courier = || {
        factory
            .courier(&tiers, factory.sender(|_| Ok(())))
            .reading_replies_with(Some(reader_of(&topic)))
    };
    topic.lock().unwrap().push(String::from("hello"));
    let mut first = courier();
    first.carry();
    let (question, unit) = factory.asks_what_to_wait_for();
    factory
        .clock
        .advance(SETTLED_AFTER + SignedDuration::from_secs(1));
    factory.carry_all(&mut first);
    drop(first);
    let reply = factory.sent()[0].1.options[1].reply.clone().unwrap();
    topic.lock().unwrap().push(reply);
    assert_eq!(factory.chosen(&question), None);

    courier().carry();

    assert_eq!(factory.chosen(&question).as_deref(), Some("long"));
    let mut store = factory.store();
    let kept = tracker::replies_read_up_to(store.sql().unwrap()).unwrap();
    assert_eq!(kept.as_deref(), Some("2"));
    let claim = Tracker::new(&mut store)
        .claim("lane-1", LEASE, factory.clock.now())
        .unwrap()
        .unwrap();
    assert_eq!(claim.unit.id, unit);
}

#[test]
fn a_reader_that_fails_is_asked_again_from_the_same_place_after_growing_pauses() {
    let factory = Factory::with_a_run(StopTime::Keep);
    let tiers = BTreeMap::new();
    let asked = Asked::default();
    let (asks, clock) = (Arc::clone(&asked), Arc::clone(&factory.clock));
    let reads: ReadsReplies = Arc::new(move |after| {
        let mut asked = asks.lock().unwrap();
        asked.push((clock.now(), after.map(str::to_owned)));
        match asked.len() {
            2..=4 => Err(String::from("no route")),
            _ => Ok(Replies {
                texts: Vec::new(),
                read_up_to: Some(String::from("m1")),
            }),
        }
    });
    let mut courier = factory
        .courier(&tiers, factory.sender(|_| Ok(())))
        .reading_replies_with(Some(reads));
    while asked.lock().unwrap().len() < 6 {
        courier.carry();
        factory.clock.advance(SignedDuration::from_secs(1));
    }
    let asked = asked.lock().unwrap();
    let pauses: Vec<SignedDuration> = asked
        .windows(2)
        .map(|two| two[1].0.duration_since(two[0].0))
        .collect();
    for (pause, least) in pauses.iter().zip([10, 10, 20, 40, 10]) {
        assert!(*pause >= SignedDuration::from_secs(least), "{pauses:?}");
    }
    assert!(pauses[4] < READS_REPLIES_EVERY * 2, "{pauses:?}");
    let places: Vec<Option<&str>> = asked.iter().map(|(_, after)| after.as_deref()).collect();
    assert_eq!(places[0], None);
    assert!(places[1..].iter().all(|after| *after == Some("m1")));
}

#[test]
fn a_reader_that_hangs_holds_up_neither_the_keeper_nor_a_message() {
    let factory = Factory::with_a_run(StopTime::Keep);
    factory.unit_claimed_by("Fold the maps", "lane-1");
    let tiers = BTreeMap::new();
    let (release, held): (Told<()>, Receiver<()>) = channel();
    let held = Mutex::new(held);
    let reads: ReadsReplies = Arc::new(move |_| {
        let _ = held.lock().unwrap().recv();
        Ok(Replies::default())
    });
    let mut courier = factory
        .courier(&tiers, factory.sender(|_| Ok(())))
        .reading_replies_with(Some(reads));
    courier.carry();
    factory.stick("Name the maps", Cause::NeedsOperator);
    factory.carry_all(&mut courier);
    assert_eq!(
        factory.lines_sent(),
        ["unit stuck: unit 2 \"Name the maps\""]
    );
    drop(release);
}
