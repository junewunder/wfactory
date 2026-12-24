#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use machines::job::Event;
use machines::told_message::State;
use rusqlite::params;
use store::Store;
use tracker::{
    Acting, Error, GivenIn, LONGEST_MESSAGE_BYTES, ToSession, ToldMessage, ToldMessages, Tracker,
    UnitId, told_messages,
};
use uuid::Uuid;

const TEXT: &str = "look at the parser";

struct Factory {
    _dir: tempfile::TempDir,
    store: Store,
    unit: UnitId,
}

fn now() -> Timestamp {
    Timestamp::UNIX_EPOCH
}

impl Factory {
    fn new() -> Factory {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        let unit = Tracker::new(&mut store)
            .add("mend it", "", "unit", now())
            .unwrap();
        Factory {
            _dir: dir,
            store,
            unit,
        }
    }

    fn claim(&mut self) -> u32 {
        Tracker::new(&mut self.store)
            .claim("lane-1", SignedDuration::from_hours(1), now())
            .unwrap()
            .unwrap()
            .attempt
    }

    fn starts(&mut self, kind: &str, attempt: u32) -> ToSession {
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             SELECT ?1, ?2, count(*), ?3, '{}', 0 FROM effect",
            params![self.unit.0, attempt, kind],
        )
        .unwrap();
        ToSession {
            unit: self.unit,
            attempt,
            effect: sql.last_insert_rowid(),
        }
    }

    fn ends(&mut self, session: ToSession) {
        self.store
            .sql()
            .unwrap()
            .execute(
                "UPDATE effect SET result = '{}', ended_at = 1 WHERE id = ?1",
                params![session.effect],
            )
            .unwrap();
    }

    fn launches(&mut self, tag: &str) {
        self.store
            .sql()
            .unwrap()
            .execute(
                "INSERT INTO job (name, tag, state, spec, launched_at) VALUES (?1, ?1, 'running', '{}', 0)",
                params![tag],
            )
            .unwrap();
    }

    fn launch_ends(&mut self, tag: &str, event: Event) {
        let job: i64 = self
            .store
            .sql()
            .unwrap()
            .query_row("SELECT id FROM job WHERE tag = ?1", [tag], |row| row.get(0))
            .unwrap();
        let mut change = self.store.change().unwrap();
        change
            .transition(
                job,
                machines::job::State::Launching,
                event,
                "jobs",
                "",
                serde_json::json!({}),
                now(),
            )
            .unwrap();
        change.commit().unwrap();
    }

    fn tell(&mut self, text: &str) -> Result<ToldMessage, Error> {
        ToldMessages::new(&mut self.store).tell(self.unit, text, &Acting::default(), now())
    }

    fn prompts(&mut self, to: ToSession, tag: &str) -> usize {
        ToldMessages::new(&mut self.store)
            .put_in_prompt(to, tag, now())
            .unwrap()
            .len()
    }

    fn answers(&mut self, to: ToSession) -> usize {
        ToldMessages::new(&mut self.store)
            .put_in_answer(to, "run_check", now())
            .unwrap()
            .len()
    }

    fn was_read(&mut self, to: ToSession, read: bool) {
        ToldMessages::new(&mut self.store)
            .prompt_was_read(to, read, now())
            .unwrap();
    }

    fn kept(&self) -> Vec<ToldMessage> {
        told_messages(self.store.sql().unwrap(), self.unit).unwrap()
    }
}

#[test]
fn a_unit_with_no_session_is_refused_with_tracker_note_and_keeps_nothing() {
    let mut factory = Factory::new();
    let refused = |factory: &mut Factory, state: &str| {
        let refusal = factory.tell(TEXT).unwrap_err().to_string();
        assert!(refusal.contains("tracker note 1"), "{refusal}");
        assert!(refusal.contains(state), "{refusal}");
    };
    refused(&mut factory, "queued");
    let attempt = factory.claim();
    refused(&mut factory, "claimed");
    let session = factory.starts("session", attempt);
    factory.tell(TEXT).unwrap();
    factory.ends(session);
    refused(&mut factory, "claimed");
    factory.starts("review", attempt);
    factory.tell(TEXT).unwrap();
    assert_eq!(factory.kept().len(), 2);
}

#[test]
fn an_empty_text_and_one_past_the_limit_are_refused() {
    let mut factory = Factory::new();
    let attempt = factory.claim();
    factory.starts("session", attempt);
    assert!(matches!(factory.tell(" \n"), Err(Error::EmptyMessage)));
    let longest = "x".repeat(LONGEST_MESSAGE_BYTES);
    assert!(matches!(
        factory.tell(&format!("{longest}x")),
        Err(Error::MessageTooLong { bytes }) if bytes == LONGEST_MESSAGE_BYTES + 1
    ));
    assert_eq!(factory.tell(&longest).unwrap().text, longest);
}

#[test]
fn a_prompt_whose_session_never_started_gives_the_message_to_the_next_one() {
    let mut factory = Factory::new();
    let attempt = factory.claim();
    let first = factory.starts("session", attempt);
    factory.tell(TEXT).unwrap();
    factory.ends(first);
    let second = factory.starts("session", attempt);
    assert_eq!(factory.prompts(second, "second"), 1);
    assert_eq!(
        factory.prompts(second, "second"),
        1,
        "the lane died before the launch and writes the prompt again"
    );
    factory.ends(second);
    let third = factory.starts("session", attempt);
    assert_eq!(factory.prompts(third, "third"), 1);
    factory.launches("third");
    assert_eq!(factory.answers(third), 0, "its prompt holds it already");
    factory.ends(third);
    let fourth = factory.starts("session", attempt);
    assert_eq!(factory.prompts(fourth, "fourth"), 0);
    let kept = factory.kept();
    let given = kept[0].given.clone().unwrap();
    assert_eq!(kept[0].state, State::Given);
    assert_eq!(given.effect, third.effect);
    assert_eq!(given.given_in, GivenIn::PromptOfJob(String::from("third")));
}

#[test]
fn a_lane_that_died_after_a_launch_that_failed_leaves_the_message_to_the_next_prompt() {
    for (event, given_again) in [
        (Event::LaunchFailed, 1),
        (Event::LaunchTimedOut, 1),
        (Event::Started, 0),
    ] {
        let mut factory = Factory::new();
        let attempt = factory.claim();
        let first = factory.starts("session", attempt);
        factory.tell(TEXT).unwrap();
        factory.ends(first);
        let second = factory.starts("session", attempt);
        assert_eq!(factory.prompts(second, "second"), 1);
        factory.launches("second");
        factory.launch_ends("second", event);
        factory.ends(second);
        let third = factory.starts("session", attempt);
        assert_eq!(factory.prompts(third, "third"), given_again, "{event}");
    }
}

#[test]
fn a_prompt_nobody_read_leaves_the_message_and_one_that_was_read_uses_it_up() {
    let mut factory = Factory::new();
    let attempt = factory.claim();
    let first = factory.starts("session", attempt);
    factory.tell(TEXT).unwrap();
    factory.ends(first);
    for (tag, read) in [("unserved", false), ("served", true)] {
        let next = factory.starts("session", attempt);
        assert_eq!(factory.prompts(next, tag), 1, "{tag}");
        factory.launches(tag);
        factory.was_read(next, read);
        factory.ends(next);
        assert_eq!(factory.kept()[0].given.is_some(), read, "{tag}");
    }
    let last = factory.starts("session", attempt);
    assert_eq!(factory.prompts(last, "last"), 0);
}

#[test]
fn a_session_of_an_earlier_attempt_does_not_take_what_the_running_one_is_told() {
    let mut factory = Factory::new();
    let attempt = factory.claim();
    let gone = factory.starts("session", attempt);
    Tracker::new(&mut factory.store)
        .release(factory.unit, attempt, "its lane died", now())
        .unwrap();
    let attempt = factory.claim();
    let running = factory.starts("session", attempt);
    factory.tell(TEXT).unwrap();
    assert_eq!(factory.answers(gone), 0);
    assert_eq!(factory.answers(running), 1);
}

#[test]
fn a_message_by_someone_acting_for_the_owner_names_them() {
    let mut factory = Factory::new();
    let attempt = factory.claim();
    factory.starts("session", attempt);
    let acting = Acting::new("overseer-1", "it edits the wrong crate").unwrap();
    let told = ToldMessages::new(&mut factory.store)
        .tell(factory.unit, TEXT, &acting, now())
        .unwrap();
    let said = told.for_the_session();
    assert!(
        said.starts_with(
            "Message from overseer-1, who acts for the person who runs this factory, written at"
        ),
        "{said}"
    );
    assert!(!said.contains("wrong crate"), "{said}");
}
