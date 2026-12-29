use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender as Told, channel};
use std::sync::{Arc, Mutex};

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use lane::{Clock, Keeper, Kept, VirtualClock};
use machines::planned_command::State;
use os::Observed;
use store::Store;
use test_services::Scripted;
use tracker::{
    AskedBy, Cause, LONGEST_MESSAGE_PAUSE, Message, MessageKind, MessageOption, NewQuestion,
    NewsKind, PlannedCommands, QuestionOption, QuietHours, Runs, StopTime, Tracker, UnitId, Up,
};

use super::{ANSWERS_WITHIN, Courier, LAST_ONES_WITHIN, LOOKS_FOR_NEWS_EVERY, Sender};
use crate::up::{KEEP_EVERY, OwnService, keep};

mod quiet_hours;
mod replies;

const LEASE: SignedDuration = SignedDuration::from_hours(12);
const A_MINUTE: SignedDuration = SignedDuration::from_mins(1);

type Sent = Arc<Mutex<Vec<(Timestamp, Message)>>>;
type Answers = Result<(), String>;

struct Factory {
    dir: tempfile::TempDir,
    clock: Arc<VirtualClock>,
    os: Scripted,
    sent: Sent,
    began: Timestamp,
    quiet: Option<QuietHours>,
}

fn open(path: &Path) -> Store {
    crate::commands::open_a_store_of_a_test(path, uuid::Uuid::from_u128(1))
}

fn close_the_run(path: &Path, now: Timestamp) {
    let mut store = open(path);
    let mut runs = Runs::new(&mut store);
    if let Some(run) = runs.open_run().unwrap() {
        assert!(runs.close(&run, || now).unwrap());
    }
}

impl Factory {
    fn with_a_run(until: StopTime) -> Factory {
        let factory = Factory::at_rest();
        factory.up(until);
        factory
    }

    fn at_rest() -> Factory {
        let began = Timestamp::from_second(1_800_000_000).unwrap();
        Factory::resting_since(began, TimeZone::UTC)
    }

    fn resting_since(began: Timestamp, zone: TimeZone) -> Factory {
        let factory = Factory {
            dir: tempfile::tempdir().unwrap(),
            clock: Arc::new(VirtualClock::new(began).in_zone(zone)),
            os: Scripted::new(),
            sent: Sent::default(),
            began,
            quiet: None,
        };
        factory.os.on_start(|_| {
            vec![Observed::Running {
                pid: 7,
                memory_in_use: None,
            }]
        });
        factory
    }

    fn up(&self, until: StopTime) {
        let up = Up {
            lanes: Some(1),
            until,
            ..Up::default()
        };
        Runs::new(&mut self.store())
            .up(&up, self.clock.now())
            .unwrap();
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("state.db")
    }

    fn store(&self) -> Store {
        open(&self.path())
    }

    fn unit_claimed_by(&self, title: &str, holder: &str) -> (UnitId, u32) {
        let mut store = self.store();
        let mut tracker = Tracker::new(&mut store);
        let now = self.clock.now();
        let unit = tracker
            .add(title, "a body to keep home", "unit", now)
            .unwrap();
        let claim = tracker.claim(holder, LEASE, now).unwrap().unwrap();
        assert_eq!(claim.unit.id, unit);
        (unit, claim.attempt)
    }

    fn stick(&self, title: &str, cause: Cause) -> UnitId {
        let (unit, attempt) = self.unit_claimed_by(title, "lane-2");
        Tracker::new(&mut self.store())
            .escalate_with_cause(
                unit,
                attempt,
                "a report to keep home",
                cause,
                self.clock.now(),
            )
            .unwrap();
        unit
    }

    fn carry_all(&self, courier: &mut Courier<'_>) {
        self.clock.advance(LOOKS_FOR_NEWS_EVERY);
        courier.carry();
        courier.hear_the_one_on_its_way();
    }

    fn lines_sent(&self) -> Vec<String> {
        self.sent().into_iter().map(|(_, sent)| sent.line).collect()
    }

    fn sender(&self, answer: impl Fn(usize) -> Answers + Send + Sync + 'static) -> Sender {
        let (sent, clock) = (Arc::clone(&self.sent), Arc::clone(&self.clock));
        Arc::new(move |message: &Message| {
            let tries = {
                let mut sent = sent.lock().unwrap();
                sent.push((clock.now(), message.clone()));
                sent.len()
            };
            answer(tries)
        })
    }

    fn courier<'a>(
        &'a self,
        tiers: &'a BTreeMap<NewsKind, tracker::Tier>,
        sender: Sender,
    ) -> Courier<'a> {
        let quiet = self.quiet.clone();
        Courier::new(self.store(), (&self.os, &*self.clock), "toy", tiers, sender)
            .quiet_in(Some(Arc::new(move || quiet.clone())))
    }

    fn sent(&self) -> Vec<(Timestamp, Message)> {
        self.sent.lock().unwrap().clone()
    }

    fn kinds_sent(&self) -> Vec<MessageKind> {
        self.sent().iter().map(|(_, sent)| sent.kind).collect()
    }

    fn keep(&self, sender: Sender) -> Kept {
        let (mut store, mut down_store) = (self.store(), self.store());
        let output_dir = self.dir.path().join("jobs");
        let launch = |member: lane::Member, _: &tracker::Run| jobs::Request {
            merge_check: false,
            sandbox: None,
            command: vec![String::from("/bin/toy"), member.to_string()],
            dir: self.dir.path().to_path_buf(),
            env: BTreeMap::new(),
            output_dir: output_dir.clone(),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
            time_limit: None,
            tag: None,
        };
        let build = os::Build::of(b"build");
        let file_build = |_: &Path| Ok(build.clone());
        let mut keeper = Keeper::new(
            &mut store,
            &self.os,
            &*self.clock,
            &launch,
            build.clone(),
            &file_build,
        );
        let tiers = BTreeMap::new();
        keep(
            &mut keeper,
            &mut down_store,
            Some(&mut self.courier(&tiers, sender)),
            &mut |_| Ok(()),
            |_| Ok(false),
            &mut crate::stack_lander::LeftBuilds::new(|| Ok(())),
            OwnService {
                forget_failed_starts: &|| Ok(()),
                disable: &|| Ok(()),
            },
        )
        .unwrap()
    }

    fn fault(&self) -> Option<crate::status::Fault> {
        let mut store = self.store();
        let landers = crate::status::Landers {
            branch: "main",
            scopes: None,
            landing_limit: lane::LANDING_LIMIT,
            fetched_base: None,
        };
        let now = self.clock.now();
        let mut shown =
            crate::status::status(&mut store, &self.os, now, None, &landers, None).unwrap();
        shown.with_messages(&store).unwrap();
        shown
            .faults
            .into_iter()
            .find(|fault| fault.key == "messages_not_taken")
    }
}

#[test]
fn a_question_reaches_the_sender_within_a_minute_while_the_only_lane_is_in_a_long_session() {
    let factory = Factory::with_a_run(StopTime::Keep);
    let (asker, attempt) = factory.unit_claimed_by("Name\nthe maps", "lane-2");
    factory.unit_claimed_by("Fold the maps", "lane-1");
    let asked_at = factory.began + SignedDuration::from_mins(5);
    let ends_at = factory.began + SignedDuration::from_mins(8);
    let (path, asked) = (factory.path(), Mutex::new(false));
    factory.clock.on_sleep(move |now| {
        if now >= asked_at && !std::mem::replace(&mut *asked.lock().unwrap(), true) {
            let option = |key: &str, label: &str| QuestionOption {
                key: key.to_owned(),
                label: label.to_owned(),
                changes: String::from("a change to keep home"),
            };
            Tracker::new(&mut open(&path))
                .add_question(
                    &NewQuestion {
                        title: "Which names?",
                        detail: "a detail to keep home",
                        options: &[option("short", "Short ones"), option("long", "Long ones")],
                        asked_by: Some(AskedBy {
                            unit: asker,
                            attempt,
                        }),
                        ..NewQuestion::default()
                    },
                    now,
                )
                .unwrap();
        }
        if now >= ends_at {
            close_the_run(&path, now);
        }
    });
    assert_eq!(factory.keep(factory.sender(|_| Ok(()))), Kept::NoRun);
    let sent = factory.sent();
    assert_eq!(
        factory.kinds_sent(),
        [NewsKind::QuestionAsked, NewsKind::RunEnded].map(MessageKind::News)
    );
    let waited = sent[0].0.duration_since(asked_at);
    assert!(waited <= A_MINUTE, "the question waited {waited:#}");
    let replies: Vec<Option<String>> = sent[0]
        .1
        .options
        .iter()
        .map(|option| option.reply.clone())
        .collect();
    assert!(replies.iter().all(Option::is_some) && replies[0] != replies[1]);
    let option = |place: usize, key: &str, label: &str| MessageOption {
        key: key.to_owned(),
        label: label.to_owned(),
        reply: replies[place].clone(),
    };
    assert_eq!(
        sent[0].1,
        Message {
            kind: MessageKind::News(NewsKind::QuestionAsked),
            factory: String::from("toy"),
            line: format!("question asked by unit {asker} \"Name the maps\": Which names?"),
            options: vec![
                option(0, "short", "Short ones"),
                option(1, "long", "Long ones"),
            ],
            held: Vec::new(),
        }
    );
    assert_eq!(
        factory.os.starts().len(),
        3,
        "the two lanes that hold a unit and the lander each started once and never ended"
    );
}

#[test]
fn the_end_of_a_run_is_sent_before_the_keeper_that_closed_it_ends() {
    let stop = Timestamp::from_second(1_800_000_000).unwrap() + A_MINUTE;
    let factory = Factory::with_a_run(StopTime::At(stop));
    factory.os.on_start(|_| {
        vec![Observed::Ended(os::End {
            how: os::How::Exited { code: 0 },
            ended_at: None,
            memory_peak: None,
            cpu_ns: None,
            timed_out: false,
            asleep: None,
        })]
    });
    let kept = factory.keep(factory.sender(|_| Ok(())));
    assert!(matches!(kept, Kept::Closed(_)), "{kept:?}");
    assert_eq!(factory.lines_sent(), ["run ended: run 1"]);
}

#[test]
fn a_keeper_gives_up_on_the_last_messages_after_a_minute_and_the_next_one_sends_them() {
    let factory = Factory::with_a_run(StopTime::Keep);
    close_the_run(&factory.path(), factory.began);
    factory.clock.advance(A_MINUTE);
    let tiers = BTreeMap::new();
    factory
        .courier(&tiers, factory.sender(|_| Ok(())))
        .carry_the_last_ones();
    assert_eq!(factory.sent(), [], "what came before the sender is not new");

    factory.stick("Fold the maps", Cause::NeedsOperator);
    let gave_up_from = factory.clock.now();
    factory
        .courier(&tiers, factory.sender(|_| Err(String::from("no route"))))
        .carry_the_last_ones();
    let took = factory.clock.now().duration_since(gave_up_from);
    assert!(
        took >= LAST_ONES_WITHIN && took < LAST_ONES_WITHIN + A_MINUTE,
        "{took:#}"
    );
    let tries = factory.sent().len();
    assert!(tries > 1, "{tries}");
    factory.clock.advance(LONGEST_MESSAGE_PAUSE);
    factory
        .courier(&tiers, factory.sender(|_| Ok(())))
        .carry_the_last_ones();
    let since = factory.kinds_sent().split_off(tries);
    assert!(
        since.contains(&MessageKind::News(NewsKind::UnitStuck)),
        "{since:?}"
    );
    assert_eq!(factory.fault(), None);
}

#[test]
fn a_message_whose_keeper_was_killed_before_it_recorded_the_answer_comes_once_more() {
    let factory = Factory::with_a_run(StopTime::Keep);
    factory.unit_claimed_by("Fold the maps", "lane-1");
    let tiers = BTreeMap::new();
    let (release, held): (Told<()>, Receiver<()>) = channel();
    let held = Mutex::new(held);
    let never_answers = factory.sender(move |_| {
        let _ = held.lock().unwrap().recv();
        Ok(())
    });
    factory.courier(&tiers, factory.sender(|_| Ok(()))).carry();
    factory.stick("Name the maps", Cause::NeedsOperator);
    factory.stick("Colour the maps", Cause::NeedsOperator);
    let mut killed = factory.courier(&tiers, never_answers);
    killed.carry();
    drop(killed);
    drop(release);

    for _ in 0..3 {
        let mut next = factory.courier(&tiers, factory.sender(|_| Ok(())));
        for _ in 0..30 {
            next.carry();
            factory.clock.advance(KEEP_EVERY);
        }
        next.hear_the_one_on_its_way();
    }
    let mut lines: BTreeMap<String, usize> = BTreeMap::new();
    for (_, message) in factory.sent() {
        *lines.entry(message.line).or_default() += 1;
    }
    assert_eq!(
        lines,
        BTreeMap::from([
            (String::from("unit stuck: unit 2 \"Name the maps\""), 2),
            (String::from("unit stuck: unit 3 \"Colour the maps\""), 1),
        ])
    );
}

#[test]
fn a_sender_that_fails_is_tried_again_with_growing_pauses_and_status_says_so_until_it_takes_it() {
    let factory = Factory::with_a_run(StopTime::Keep);
    factory.unit_claimed_by("Fold the maps", "lane-1");
    let tiers = BTreeMap::new();
    let sender = factory.sender(|tries| match tries {
        1 | 2 | 4 => Err(String::from("no route")),
        3 => panic!("the third try panics"),
        _ => Ok(()),
    });
    let mut courier = factory.courier(&tiers, sender);
    courier.carry();
    factory.stick("Name the maps", Cause::NeedsOperator);
    factory.clock.advance(SignedDuration::from_secs(10));
    let failed_since = factory.clock.now();
    while factory.sent().len() < 4 {
        courier.carry();
        factory.clock.advance(SignedDuration::from_secs(1));
    }
    courier.hear_the_one_on_its_way();
    let fault = factory.fault().unwrap();
    assert!(
        fault.since >= failed_since && fault.since <= failed_since + ANSWERS_WITHIN,
        "{fault:?}"
    );
    for says in ["unit 2", "Name the maps", "no route"] {
        assert!(fault.reason.contains(says), "{fault:?}");
    }
    while factory.sent().len() < 5 {
        courier.carry();
        factory.clock.advance(SignedDuration::from_secs(1));
    }
    courier.hear_the_one_on_its_way();
    assert_eq!(factory.fault(), None);
    let sent = factory.sent();
    let pauses: Vec<SignedDuration> = sent
        .windows(2)
        .map(|two| two[1].0.duration_since(two[0].0))
        .collect();
    for (pause, least) in pauses.iter().zip([10, 20, 40, 80]) {
        assert!(*pause >= SignedDuration::from_secs(least), "{pauses:?}");
    }
}

#[test]
fn a_sender_that_hangs_holds_up_neither_the_keeper_nor_another_message() {
    let factory = Factory::with_a_run(StopTime::Keep);
    factory.unit_claimed_by("Fold the maps", "lane-1");
    let tiers = BTreeMap::new();
    let (release, held): (Told<()>, Receiver<()>) = channel();
    let held = Mutex::new(held);
    let sender = factory.sender(move |tries| {
        if tries == 1 {
            let _ = held.lock().unwrap().recv();
        }
        Ok(())
    });
    let mut courier = factory.courier(&tiers, sender);
    courier.carry();
    factory.stick("Name the maps", Cause::NeedsOperator);
    factory.stick("Colour the maps", Cause::NeedsOperator);
    factory.clock.advance(SignedDuration::from_secs(10));
    courier.carry();
    assert_eq!(
        factory.sent().len(),
        1,
        "carry comes back without an answer"
    );
    factory.clock.advance(ANSWERS_WITHIN);
    courier.carry();
    courier.hear_the_one_on_its_way();
    let sent = factory.sent();
    assert!(sent[1].1.line.contains("Colour the maps"), "{sent:?}");
    let fault = factory.fault().unwrap();
    assert!(fault.reason.contains("gave no answer within"), "{fault:?}");
    drop(release);
}

#[test]
fn units_found_stuck_for_one_cause_at_one_look_are_one_message_that_names_each() {
    let factory = Factory::with_a_run(StopTime::Keep);
    factory.unit_claimed_by("Fold the maps", "lane-1");
    let tiers = BTreeMap::new();
    let mut courier = factory.courier(&tiers, factory.sender(|_| Ok(())));
    courier.carry();
    for title in ["Name the maps", "Colour the maps", "Sell the maps"] {
        factory.stick(title, Cause::Network);
    }
    factory.carry_all(&mut courier);
    for title in ["Print the maps", "Hang the maps"] {
        factory.stick(title, Cause::Network);
    }
    factory.carry_all(&mut courier);
    factory.stick("Burn the maps", Cause::Network);
    factory.carry_all(&mut courier);
    assert_eq!(
        factory.lines_sent(),
        [
            "unit stuck: unit 2 \"Name the maps\", and for the same cause units 3, 4",
            "unit stuck: unit 5 \"Print the maps\", and for the same cause unit 6",
            "unit stuck: unit 7 \"Burn the maps\"",
        ]
    );
}

#[test]
fn a_unit_stuck_for_a_cause_whose_earlier_unit_was_requeued_is_sent() {
    let factory = Factory::with_a_run(StopTime::Keep);
    factory.unit_claimed_by("Fold the maps", "lane-1");
    let tiers = BTreeMap::new();
    let mut courier = factory.courier(&tiers, factory.sender(|_| Ok(())));
    courier.carry();
    let earlier = factory.stick("Name the maps", Cause::Network);
    factory.carry_all(&mut courier);
    let mut store = factory.store();
    let mut tracker = Tracker::new(&mut store);
    let now = factory.clock.now();
    tracker
        .requeue(earlier, "the network is back", now)
        .unwrap();
    let again = tracker.claim("lane-2", LEASE, now).unwrap().unwrap();
    assert_eq!(again.unit.id, earlier);
    tracker
        .finish(earlier, again.attempt, "it worked", now)
        .unwrap();
    factory.clock.advance(SignedDuration::from_mins(24));
    factory.stick("Colour the maps", Cause::Network);
    factory.carry_all(&mut courier);
    assert_eq!(
        factory.lines_sent(),
        [
            "unit stuck: unit 2 \"Name the maps\"",
            "unit stuck: unit 3 \"Colour the maps\"",
        ]
    );
}

#[test]
fn a_unit_stuck_for_a_cause_that_stopped_another_before_the_first_up_with_a_sender_is_sent() {
    let factory = Factory::at_rest();
    factory.stick("Name the maps", Cause::Network);
    factory.clock.advance(A_MINUTE);
    factory.up(StopTime::Keep);
    factory.unit_claimed_by("Fold the maps", "lane-1");
    let tiers = BTreeMap::new();
    let mut courier = factory.courier(&tiers, factory.sender(|_| Ok(())));
    factory.carry_all(&mut courier);
    assert_eq!(factory.sent(), [], "what came before the sender is not new");
    factory.clock.advance(A_MINUTE);
    factory.stick("Colour the maps", Cause::Network);
    factory.carry_all(&mut courier);
    assert_eq!(
        factory.lines_sent(),
        ["unit stuck: unit 3 \"Colour the maps\""]
    );
}

#[test]
fn what_the_sender_and_the_keeper_log_of_a_message_carries_its_id_its_kind_and_the_try() {
    let factory = Factory::with_a_run(StopTime::Keep);
    factory.unit_claimed_by("Fold the maps", "lane-1");
    let log = factory.dir.path().join("log.db");
    let (layer, guard) =
        logdb::open(&log, String::from("test"), |error| panic!("{error}")).unwrap();
    test_log::captured_by(layer, || {
        let capture = test_log::this_threads_capture();
        let path = factory.path();
        let sender = factory.sender(move |tries| {
            capture.takes(|| tracing::warn!(tries, "sender.refused"));
            if tries == 1 {
                return Err(String::from("no route"));
            }
            open(&path)
                .sql()
                .unwrap()
                .execute("UPDATE operator_message SET state = 'taken'", [])
                .unwrap();
            Ok(())
        });
        let tiers = BTreeMap::new();
        let mut courier = factory.courier(&tiers, sender);
        courier.carry();
        factory.stick("Name the maps", Cause::NeedsOperator);
        factory.carry_all(&mut courier);
        factory.clock.advance(LONGEST_MESSAGE_PAUSE);
        factory.carry_all(&mut courier);
    });
    drop(guard);
    let logged = |name: &str| {
        logdb::Reader::open(&log, None)
            .unwrap()
            .query(&format!(
                "SELECT DISTINCT span.name, span.fields ->> '$.id', span.fields ->> '$.kind',
                   span.fields ->> '$.try'
                 FROM event JOIN span ON span.id = event.span
                 WHERE event.name = '{name}' ORDER BY span.id"
            ))
            .unwrap()
            .rows
    };
    let around = |tries: u32| {
        vec![
            serde_json::json!("message"),
            serde_json::json!(1),
            serde_json::json!("unit_stuck"),
            serde_json::json!(tries),
        ]
    };
    assert_eq!(logged("sender.refused"), [around(1), around(2)]);
    assert_eq!(logged("messages.failed"), [around(2)]);
    let added = logdb::Reader::open(&log, None)
        .unwrap()
        .query("SELECT fields ->> '$.id' FROM event WHERE name = 'message.added'")
        .unwrap();
    assert_eq!(added.rows, [[serde_json::json!(1)]]);
}

#[test]
fn a_planned_command_that_was_cut_off_is_sent_once_with_nobody_asking_for_status_or_news() {
    let factory = Factory::with_a_run(StopTime::Keep);
    let tiers = BTreeMap::new();
    let mut courier = factory.courier(&tiers, factory.sender(|_| Ok(())));
    let mut store = factory.store();
    let mut commands = PlannedCommands::new(&mut store);
    let at = factory.clock.now() + A_MINUTE;
    let words = [String::from("down")];
    let id = commands.plan(&words, at, factory.clock.now()).unwrap().id;
    factory.carry_all(&mut courier);
    factory.clock.advance(A_MINUTE);
    commands.start(id, factory.clock.now()).unwrap();
    for _ in 0..5 {
        factory.carry_all(&mut courier);
    }
    drop(courier);
    let mut next_keepers = factory.courier(&tiers, factory.sender(|_| Ok(())));
    for _ in 0..5 {
        factory.carry_all(&mut next_keepers);
    }
    assert_eq!(factory.lines_sent(), ["planned command failed: command 1"]);
    assert_eq!(commands.get(id).unwrap().state, State::Failed);
}

#[test]
fn a_reminder_the_sender_is_never_handed_is_not_counted_as_told() {
    let three_days = SignedDuration::from_hours(3 * 24);
    let factory = Factory::with_a_run(StopTime::Keep);
    let tiers = BTreeMap::from([(NewsKind::WaitingOnPeople, tracker::Tier::Summary)]);
    let mut courier = factory.courier(&tiers, factory.sender(|_| Ok(())));
    factory.carry_all(&mut courier);
    let (unit, attempt) = factory.unit_claimed_by("Merge the parser", "lane-2");
    let mut store = factory.store();
    let waits = tracker::WaitInput {
        on: vec![tracker::On::Probe {
            name: String::from(lane::OWNER_PR_PROBE),
            arg: String::from("7@abc"),
        }],
        wake_on_stalled: false,
        give_up_after: None,
    };
    let now = factory.clock.now();
    store
        .sql()
        .unwrap()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 0, 'wait', ?3, ?4)",
            rusqlite::params![
                unit.0,
                attempt,
                serde_json::to_string(&waits).unwrap(),
                now.as_millisecond()
            ],
        )
        .unwrap();
    Tracker::new(&mut store)
        .suspend(unit, attempt, "waits", now)
        .unwrap();
    let mut asks = |name: &'static str| {
        let review = tracker::Probe::new(lane::OWNER_PR_PROBE, SignedDuration::ZERO, move |_| {
            Ok(tracker::Probing::WaitsFor {
                action: tracker::RequestedAction::Review,
                why: String::from("pull request #7 needs a review"),
                people: vec![name.to_owned()],
                you: false,
            })
        });
        let ran = tracker::Probes::new(&mut store).run_due(&[review], &|| factory.clock.now());
        assert_eq!(ran.unwrap().len(), 1);
    };
    asks("ada");
    factory.clock.advance(three_days);
    factory.carry_all(&mut courier);
    assert_eq!(factory.lines_sent(), Vec::<String>::new());
    asks("bo");
    let bo_is_due = factory.clock.now() + three_days + tracker::SETTLED_AFTER;
    let store = factory.store();
    let after = courier.cursor.unwrap();
    let told = crate::status::read_news(&store, after, bo_is_due, &tiers).unwrap();
    let of_bo = |told: &&crate::status::TieredItem| {
        told.item.kind == NewsKind::WaitingOnPeople && told.item.says.contains("bo")
    };
    assert_eq!(
        told.items.iter().filter(of_bo).count(),
        1,
        "{:?}",
        told.items
    );
}
