use machines::planned_command::Event;
use tracker::QuestionRef;

use super::*;

const NIGHT: &str = "23:00-08:00";
const LOOKED_AT_EVERY_MINUTE_FOR: SignedDuration = SignedDuration::from_mins(5);
const A_QUARTER_OF_AN_HOUR: SignedDuration = SignedDuration::from_mins(15);

fn local(zone: &TimeZone, at: &str) -> Timestamp {
    at.parse::<jiff::civil::DateTime>()
        .unwrap()
        .to_zoned_datetime(zone.clone())
        .unwrap()
        .timestamp()
}

impl Factory {
    fn quiet_at_night_since(zone: &str, at: &str) -> Factory {
        let zone = TimeZone::get(zone).unwrap();
        let mut factory = Factory::resting_since(local(&zone, at), zone);
        factory.quiet = Some(QuietHours::new(NIGHT.parse().unwrap()));
        factory.up(StopTime::Keep);
        factory.unit_claimed_by("Fold the maps", "lane-1");
        factory
    }

    fn since_the_last_evening(at: &str) -> Factory {
        Factory::quiet_at_night_since("UTC", &format!("2026-12-02T{at}"))
    }

    fn carries_until(&self, courier: &mut Courier<'_>, at: &str) {
        let until = local(&self.clock.zone(), at);
        let first_minutes = self.clock.now() + LOOKED_AT_EVERY_MINUTE_FOR;
        while self.clock.now() < until {
            let step = if self.clock.now() < first_minutes {
                A_MINUTE
            } else {
                A_QUARTER_OF_AN_HOUR
            };
            self.clock
                .advance(step.min(until.duration_since(self.clock.now())));
            courier.carry();
            courier.hear_the_one_on_its_way();
        }
    }

    fn asks(&self, title: &str) -> QuestionRef {
        let question = NewQuestion {
            title,
            ..NewQuestion::default()
        };
        Tracker::new(&mut self.store())
            .add_question(&question, self.clock.now())
            .unwrap()
            .reference()
    }

    fn answers(&self, question: &QuestionRef) {
        Tracker::new(&mut self.store())
            .answer(question, None, "short ones", self.clock.now())
            .unwrap();
    }

    fn requeues(&self, unit: UnitId) {
        Tracker::new(&mut self.store())
            .requeue(unit, "try again", self.clock.now())
            .unwrap();
    }

    fn finds_the_branch_broken(&self, unit: UnitId) {
        let result = r#"{"base":"b4se","known":{"verdict":"fail"}}"#;
        let now = self.clock.now().as_millisecond();
        let store = self.store();
        let conn = store.sql().unwrap();
        conn.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             VALUES (?1, 1, 99, ?2, '{\"check\":\"tests\"}', ?3)",
            rusqlite::params![unit.0, tracker::GATE_BASE_STEP, now],
        )
        .unwrap();
        conn.execute(
            "UPDATE effect SET result = ?1, ended_at = ?2 WHERE id = last_insert_rowid()",
            rusqlite::params![result, now],
        )
        .unwrap();
    }

    fn only_message(&self) -> (Timestamp, Message) {
        let sent = self.sent();
        assert_eq!(sent.len(), 1, "{sent:?}");
        sent[0].clone()
    }
}

#[test]
fn a_unit_stuck_at_two_is_named_by_one_message_at_eight_and_nothing_is_sent_before() {
    let factory = Factory::since_the_last_evening("02:00");
    let tiers = BTreeMap::new();
    let mut courier = factory.courier(&tiers, factory.sender(|_| Ok(())));
    courier.carry();
    factory.stick("Name the maps", Cause::NeedsOperator);
    factory.carries_until(&mut courier, "2026-12-02T07:59:59");
    assert_eq!(factory.sent(), []);
    factory.carries_until(&mut courier, "2026-12-02T12:00");
    let (at, message) = factory.only_message();
    assert_eq!(at, local(&TimeZone::UTC, "2026-12-02T08:00:59"));
    assert_eq!(
        message,
        Message {
            kind: MessageKind::HeldInQuietHours,
            factory: String::from("toy"),
            line: String::from("held in the quiet hours: 1 stuck unit"),
            options: Vec::new(),
            held: vec![String::from("unit stuck: unit 2 \"Name the maps\"")],
        }
    );
}

#[test]
fn quiet_hours_cross_midnight_at_the_wall_clocks_times_also_when_the_clocks_change() {
    for (evening, morning) in [
        ("2026-12-01", "2026-12-02"),
        ("2026-03-28", "2026-03-29"),
        ("2026-10-24", "2026-10-25"),
    ] {
        let factory = Factory::quiet_at_night_since("Europe/Berlin", &format!("{evening}T22:50"));
        let tiers = BTreeMap::new();
        let mut courier = factory.courier(&tiers, factory.sender(|_| Ok(())));
        courier.carry();
        factory.stick("Name the maps", Cause::NeedsOperator);
        factory.carries_until(&mut courier, &format!("{evening}T22:59"));
        assert_eq!(
            factory.lines_sent(),
            ["unit stuck: unit 2 \"Name the maps\""],
            "{evening}"
        );
        factory.carries_until(&mut courier, &format!("{evening}T23:00"));
        factory.stick("Colour the maps", Cause::NeedsOperator);
        factory.carries_until(&mut courier, &format!("{morning}T07:59"));
        assert_eq!(factory.sent().len(), 1, "{evening}");
        factory.carries_until(&mut courier, &format!("{morning}T08:00"));
        assert_eq!(
            factory.sent()[1].1.held,
            ["unit stuck: unit 3 \"Colour the maps\""],
            "{morning}"
        );
    }
}

#[test]
fn what_was_settled_in_the_night_is_left_out_of_the_mornings_message() {
    let factory = Factory::since_the_last_evening("02:00");
    let tiers = BTreeMap::new();
    let mut courier = factory.courier(&tiers, factory.sender(|_| Ok(())));
    courier.carry();
    let answered = factory.asks("Which names?");
    factory.asks("Which colours?");
    let requeued = factory.stick("Name the maps", Cause::Network);
    factory.stick("Colour the maps", Cause::Network);
    let run = {
        let mut store = factory.store();
        let run = Runs::new(&mut store).open_run().unwrap().unwrap().id;
        Runs::new(&mut store)
            .leave_down(run, 1, "it died", || factory.clock.now())
            .unwrap();
        run
    };
    let mut store = factory.store();
    let mut commands = PlannedCommands::new(&mut store);
    let now = factory.clock.now();
    let words = [String::from("down")];
    let planned = commands.plan(&words, now + A_MINUTE, now).unwrap().id;
    commands.start(planned, now).unwrap();
    commands
        .end(planned, Event::Fail, "it failed", now)
        .unwrap();
    factory.carries_until(&mut courier, "2026-12-02T07:00");
    let held: u32 = factory
        .store()
        .sql()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM operator_message WHERE state = 'held'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(held, 5);

    factory.answers(&answered);
    factory.requeues(requeued);
    commands.dismiss(planned, factory.clock.now()).unwrap();
    assert!(
        Runs::new(&mut factory.store())
            .try_again(run, 1, factory.clock.now())
            .unwrap()
    );
    factory.carries_until(&mut courier, "2026-12-02T09:00");
    let (_, message) = factory.only_message();
    assert_eq!(
        message.line,
        "held in the quiet hours: 1 question and 1 stuck unit"
    );
    assert_eq!(
        message.held,
        [
            "question asked: Which colours?",
            "unit stuck: unit 3 \"Colour the maps\""
        ]
    );
}

#[test]
fn a_night_whose_only_question_was_answered_sends_nothing_in_the_morning() {
    let factory = Factory::since_the_last_evening("02:00");
    let tiers = BTreeMap::new();
    let mut courier = factory.courier(&tiers, factory.sender(|_| Ok(())));
    courier.carry();
    let question = factory.asks("Which names?");
    factory.carries_until(&mut courier, "2026-12-02T07:00");
    factory.answers(&question);
    factory.carries_until(&mut courier, "2026-12-02T09:00");
    assert_eq!(factory.sent(), []);
}

#[test]
fn a_unit_that_got_stuck_twice_in_the_night_is_counted_once_and_titles_stop_at_eight() {
    let factory = Factory::since_the_last_evening("02:00");
    let tiers = BTreeMap::new();
    let mut courier = factory.courier(&tiers, factory.sender(|_| Ok(())));
    courier.carry();
    let twice = factory.stick("Name the maps", Cause::NeedsOperator);
    factory.carries_until(&mut courier, "2026-12-02T03:00");
    factory.requeues(twice);
    let now = factory.clock.now();
    let mut store = factory.store();
    let mut tracker = Tracker::new(&mut store);
    let again = tracker.claim("lane-2", LEASE, now).unwrap().unwrap();
    tracker
        .escalate_with_cause(twice, again.attempt, "again", Cause::NeedsOperator, now)
        .unwrap();
    for number in 2..=10 {
        factory.stick(&format!("Map {number}"), Cause::NeedsOperator);
    }
    factory.carries_until(&mut courier, "2026-12-02T08:00");
    let (_, message) = factory.only_message();
    assert_eq!(message.line, "held in the quiet hours: 10 stuck units");
    assert_eq!(message.held.len(), 9, "{message:?}");
    assert_eq!(message.held[8], "and 2 more");
}

#[test]
fn a_broken_branch_is_sent_at_once_unless_the_operator_named_other_kinds() {
    for (ring_anyway, sent_at_night) in [
        (None, NewsKind::BranchBroken),
        (Some(NewsKind::UnitStuck), NewsKind::UnitStuck),
    ] {
        let mut factory = Factory::since_the_last_evening("02:00");
        if let (Some(kind), Some(quiet)) = (ring_anyway, &mut factory.quiet) {
            quiet.ring_anyway = [kind].into();
        }
        let tiers = BTreeMap::new();
        let mut courier = factory.courier(&tiers, factory.sender(|_| Ok(())));
        courier.carry();
        let unit = factory.stick("Name the maps", Cause::NeedsOperator);
        factory.finds_the_branch_broken(unit);
        factory.carries_until(&mut courier, "2026-12-02T02:01");
        assert_eq!(factory.kinds_sent(), [MessageKind::News(sent_at_night)]);
        factory.carries_until(&mut courier, "2026-12-02T08:00");
        assert_eq!(
            factory.kinds_sent()[1..],
            [MessageKind::HeldInQuietHours],
            "{ring_anyway:?}"
        );
    }
}

#[test]
fn a_run_that_ends_in_the_quiet_hours_sends_all_that_is_held_with_its_last_message() {
    let factory = Factory::since_the_last_evening("02:00");
    let ends_at = factory.began + SignedDuration::from_mins(5);
    let path = factory.path();
    factory.stick("Name the maps", Cause::NeedsOperator);
    factory.asks("Which names?");
    factory.clock.on_sleep(move |now| {
        if now >= ends_at {
            close_the_run(&path, now);
        }
    });
    assert_eq!(factory.keep(factory.sender(|_| Ok(()))), Kept::NoRun);
    let (at, message) = factory.only_message();
    assert!(at >= ends_at && at < ends_at + A_MINUTE, "{at}");
    assert_eq!(message.kind, MessageKind::News(NewsKind::RunEnded));
    assert_eq!(
        message.line,
        "run ended: run 1, and held in the quiet hours: 1 question and 1 stuck unit"
    );
    assert_eq!(
        message.held,
        [
            "question asked: Which names?",
            "unit stuck: unit 2 \"Name the maps\""
        ]
    );
}

#[test]
fn a_message_the_sender_refused_before_the_hours_is_held_and_is_no_fault_until_they_end() {
    let factory = Factory::since_the_last_evening("22:58");
    let tiers = BTreeMap::new();
    let refuses = factory.sender(|_| Err(String::from("no route")));
    let mut courier = factory.courier(&tiers, refuses);
    courier.carry();
    factory.stick("Name the maps", Cause::NeedsOperator);
    factory.carries_until(&mut courier, "2026-12-02T22:59");
    assert!(factory.fault().is_some());
    let tried = factory.sent().len();
    factory.carries_until(&mut courier, "2026-12-03T07:59");
    assert_eq!(factory.sent().len(), tried);
    assert_eq!(factory.fault(), None);

    factory.carries_until(&mut courier, "2026-12-03T23:00");
    let tried_by_day = factory.sent().len();
    assert!(tried_by_day > tried);
    assert!(factory.fault().is_some());
    factory.carries_until(&mut courier, "2026-12-04T07:59");
    assert_eq!(
        factory.sent().len(),
        tried_by_day,
        "what was held one night does not ring in the next"
    );
}

fn check_that_failed_on(pull_request: u64) -> tracker::FailedCheck {
    tracker::FailedCheck {
        check: String::from("tests"),
        quick: false,
        pull_requests: vec![pull_request],
        failures: vec![format!("test of {pull_request}")],
        job: jobs::JobId(1),
        output: PathBuf::from("output"),
    }
}

#[test]
fn a_stack_check_that_passed_since_is_left_out_and_one_whose_lander_only_ended_is_not() {
    for (lander_ends, named) in [(false, 0), (true, 1)] {
        let factory = Factory::since_the_last_evening("02:00");
        let tiers = BTreeMap::new();
        let mut courier = factory.courier(&tiers, factory.sender(|_| Ok(())));
        courier.carry();
        let heads = BTreeMap::from([(5, String::from("head"))]);
        let mut store = factory.store();
        let mut stacks = tracker::FailedStacks::new(&mut store);
        let failed_at = factory.clock.now();
        let told = stacks.failed(check_that_failed_on(5), heads.clone(), failed_at);
        assert!(told.unwrap());
        factory.carries_until(&mut courier, "2026-12-02T03:00");
        let now = factory.clock.now();
        if lander_ends {
            stacks.lander_ended(now).unwrap();
        } else {
            stacks.passed(false, &heads, now).unwrap();
        }
        factory.carries_until(&mut courier, "2026-12-02T08:00");
        assert_eq!(factory.sent().len(), named, "{:?}", factory.sent());
    }
}

#[test]
fn a_landing_that_stalled_and_went_on_in_the_night_is_left_out() {
    for (goes_on, named) in [(true, 0), (false, 1)] {
        let factory = Factory::since_the_last_evening("02:00");
        let tiers = BTreeMap::new();
        let mut courier = factory.courier(&tiers, factory.sender(|_| Ok(())));
        courier.carry();
        let mut store = factory.store();
        let run = Runs::new(&mut store).open_run().unwrap().unwrap().id;
        let mut watch = tracker::LandingWatch::new(&mut store);
        let stalled = tracker::StalledLanding {
            since: factory.began,
            says: String::from("nothing lands"),
        };
        assert!(watch.stall(run, &stalled, factory.clock.now()).unwrap());
        factory.carries_until(&mut courier, "2026-12-02T03:00");
        if goes_on {
            assert!(
                watch
                    .resume(run, "one landed", factory.clock.now())
                    .unwrap()
            );
        }
        factory.carries_until(&mut courier, "2026-12-02T08:00");
        assert_eq!(factory.sent().len(), named, "{:?}", factory.sent());
    }
}

#[test]
fn the_end_of_an_earlier_run_rings_only_if_it_still_had_work() {
    for had_work in [true, false] {
        let mut factory =
            Factory::resting_since(local(&TimeZone::UTC, "2026-12-02T02:00"), TimeZone::UTC);
        factory.quiet = Some(QuietHours::new(NIGHT.parse().unwrap()));
        factory.up(StopTime::Keep);
        let tiers = BTreeMap::new();
        let mut courier = factory.courier(&tiers, factory.sender(|_| Ok(())));
        courier.carry();
        if had_work {
            let mut store = factory.store();
            Tracker::new(&mut store)
                .add("Fold the maps", "", "unit", factory.clock.now())
                .unwrap();
        }
        close_the_run(&factory.path(), factory.clock.now());
        factory.carries_until(&mut courier, "2026-12-02T03:00");
        assert_eq!(factory.sent().len(), usize::from(had_work));
        factory.carries_until(&mut courier, "2026-12-02T08:00");
        assert_eq!(factory.only_message().1.line, "run ended: run 1");
    }
}
