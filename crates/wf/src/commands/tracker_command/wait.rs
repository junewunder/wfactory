use std::process::ExitCode;

use jiff::SignedDuration;
use lane::Clock;
use serde::Serialize;
use store::Store;
use tracker::{ComeTo, Question, Runs, UnitId};

use super::questions::option_lines;
use crate::SystemClock;
use crate::commands::{Call, open_store};
use crate::output::Render;

pub const NEEDS_SOMEBODY_EXIT: u8 = 6;
pub const TIME_OVER_EXIT: u8 = 7;

const LOOK_AGAIN: SignedDuration = SignedDuration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Until {
    First,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Ended {
    Done,
    NeedsSomebody,
    TimeOver,
}

impl Ended {
    fn exit(self) -> ExitCode {
        match self {
            Ended::Done => ExitCode::SUCCESS,
            Ended::NeedsSomebody => ExitCode::from(NEEDS_SOMEBODY_EXIT),
            Ended::TimeOver => ExitCode::from(TIME_OVER_EXIT),
        }
    }
}

#[derive(Debug, Serialize)]
struct Waited {
    ended: Ended,
    units: Vec<ComeTo>,
}

pub(super) fn wait(
    ids: &[UnitId],
    until: Until,
    length: Option<SignedDuration>,
    call: Call<'_>,
) -> anyhow::Result<ExitCode> {
    let mut store = open_store(call.state_dir, call.now)?;
    let waited = wait_for(
        &mut store,
        ids,
        until,
        length,
        &SystemClock,
        &crate::output::step,
    )?;
    call.out.show(&waited)?;
    Ok(waited.ended.exit())
}

fn wait_for(
    store: &mut Store,
    ids: &[UnitId],
    until: Until,
    length: Option<SignedDuration>,
    clock: &dyn Clock,
    say: &dyn Fn(&str),
) -> anyhow::Result<Waited> {
    let mut once = Vec::new();
    for id in ids {
        if !once.contains(id) {
            once.push(*id);
        }
    }
    let began = clock.awake();
    let mut first_look = true;
    loop {
        let units = look(store, &once, clock)?;
        if let Some(ended) = ended(&units, until) {
            return Ok(Waited { ended, units });
        }
        if first_look && Runs::new(store).open_run()?.is_none() {
            say(&nothing_moves(&units));
        }
        first_look = false;
        let left = length.map(|length| length.saturating_sub(clock.awake().saturating_sub(began)));
        if left.is_some_and(|left| left <= SignedDuration::ZERO) {
            return Ok(Waited {
                ended: Ended::TimeOver,
                units,
            });
        }
        clock.sleep(left.map_or(LOOK_AGAIN, |left| left.min(LOOK_AGAIN)));
    }
}

fn look(store: &Store, ids: &[UnitId], clock: &dyn Clock) -> anyhow::Result<Vec<ComeTo>> {
    let snapshot = store.sql()?.unchecked_transaction()?;
    let now = clock.now();
    Ok(ids
        .iter()
        .map(|id| tracker::come_to(&snapshot, *id, now))
        .collect::<Result<_, _>>()?)
}

fn ended(units: &[ComeTo], until: Until) -> Option<Ended> {
    let mut there = units.iter().filter(|unit| !unit.goes_on()).peekable();
    let over = match until {
        Until::First => there.peek().is_some(),
        Until::All => !units.iter().any(ComeTo::goes_on),
    };
    over.then(|| {
        if there.all(ComeTo::is_done) {
            Ended::Done
        } else {
            Ended::NeedsSomebody
        }
    })
}

fn nothing_moves(units: &[ComeTo]) -> String {
    let going: Vec<String> = units
        .iter()
        .filter(|unit| unit.goes_on())
        .map(|unit| unit.unit.to_string())
        .collect();
    let (named, them) = match going.as_slice() {
        [one] => (format!("unit {one}"), "it"),
        _ => (format!("units {}", going.join(", ")), "them"),
    };
    format!(
        "no run is open, so nothing will move {named} until `up` starts one or somebody works {them} by hand; waiting all the same"
    )
}

fn question_lines(question: &Question) -> Vec<String> {
    let reference = question.reference();
    let mut lines = vec![format!("  asks {reference}: {}", question.title)];
    lines.extend(
        question
            .detail
            .lines()
            .chain(option_lines(question).iter().map(String::as_str))
            .map(|line| format!("    {line}")),
    );
    if let Some(later) = &question.takes_default {
        lines.push(format!("    {later}"));
    }
    let key = if question.options.is_empty() {
        ""
    } else {
        " KEY"
    };
    lines.push(format!(
        "    answer it with `tracker answer {reference}{key} --note WHY`"
    ));
    lines
}

impl Render for Waited {
    fn human(&self) -> String {
        let mut lines = Vec::new();
        if self.ended == Ended::TimeOver {
            lines.push(String::from("the time is over"));
        }
        for unit in &self.units {
            lines.push(format!(
                "unit {} {:?}: {}",
                unit.unit, unit.title, unit.stands
            ));
            lines.extend(unit.questions.iter().flat_map(question_lines));
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::path::Path;

    use jiff::{SignedDuration, Timestamp};
    use lane::Clock;
    use store::Store;
    use tracker::{
        AskedBy, CandidateId, HandOff, LanderTakes, NewQuestion, QuestionOption, Runs, Tracker,
        UnitId, Up,
    };

    use super::{Ended, Until, Waited, wait_for};
    use crate::output::Render;

    const LIMIT: SignedDuration = SignedDuration::from_mins(5);

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + second).unwrap()
    }

    fn opened(dir: &Path) -> Store {
        crate::commands::open_a_store_of_a_test(&dir.join("state.db"), uuid::Uuid::from_u128(1))
    }

    type Act<'a> = Box<dyn FnMut(&mut Tracker<'_>, i64) + 'a>;

    struct Meanwhile<'a> {
        slept: Cell<SignedDuration>,
        looks: Cell<i64>,
        store: RefCell<Store>,
        act: RefCell<Act<'a>>,
    }

    impl Clock for Meanwhile<'_> {
        fn now(&self) -> Timestamp {
            at(100) + self.slept.get()
        }

        fn awake(&self) -> SignedDuration {
            self.slept.get()
        }

        fn sleep(&self, duration: SignedDuration) {
            self.slept.set(self.slept.get() + duration);
            self.looks.set(self.looks.get() + 1);
            let mut store = self.store.borrow_mut();
            (self.act.borrow_mut())(&mut Tracker::new(&mut store), self.looks.get());
        }
    }

    struct Told {
        waited: Waited,
        looks: i64,
        said: Vec<String>,
    }

    fn told<'a>(
        dir: &Path,
        ids: &[UnitId],
        until: Until,
        act: impl FnMut(&mut Tracker<'_>, i64) + 'a,
    ) -> Told {
        let clock = Meanwhile {
            slept: Cell::new(SignedDuration::ZERO),
            looks: Cell::new(0),
            store: RefCell::new(opened(dir)),
            act: RefCell::new(Box::new(act)),
        };
        let said = RefCell::new(Vec::new());
        let say = |line: &str| said.borrow_mut().push(line.to_owned());
        let waited = wait_for(&mut opened(dir), ids, until, Some(LIMIT), &clock, &say).unwrap();
        Told {
            waited,
            looks: clock.looks.get(),
            said: said.into_inner(),
        }
    }

    fn claimed(tracker: &mut Tracker<'_>, title: &str) -> UnitId {
        let id = tracker.add(title, "", "unit", at(0)).unwrap();
        claim(tracker);
        id
    }

    fn claim(tracker: &mut Tracker<'_>) -> u32 {
        tracker
            .claim("lane-1", SignedDuration::from_hours(1), at(1))
            .unwrap()
            .unwrap()
            .attempt
    }

    fn landing(tracker: &mut Tracker<'_>, id: UnitId, attempt: u32) -> CandidateId {
        let hand_off = HandOff {
            commit: String::from("c1"),
            base: String::from("b1"),
            checked: serde_json::json!({}),
            checks: serde_json::json!([]),
            scope: None,
        };
        let candidate = tracker.hand_off(id, attempt, &hand_off, at(2)).unwrap().1;
        tracker
            .take(at(3), None, &LanderTakes::Every)
            .unwrap()
            .unwrap();
        candidate
    }

    #[test]
    fn a_unit_that_gets_stuck_parked_or_dropped_ends_the_wait_at_the_next_look_with_the_reason() {
        type Moves = fn(&mut Tracker<'_>, UnitId);
        let ways: [(&str, Moves); 3] = [
            ("stuck", |tracker, id| {
                drop(tracker.escalate(id, 1, "no paint", at(5)).unwrap());
            }),
            ("parked", |tracker, id| {
                tracker.release(id, 1, "", at(5)).unwrap();
                drop(tracker.park(id, "no paint", at(6)).unwrap());
            }),
            ("dropped", |tracker, id| {
                tracker.release(id, 1, "", at(5)).unwrap();
                drop(tracker.drop_unit(id, "no paint", at(6)).unwrap());
            }),
        ];
        for (state, moves) in ways {
            let dir = tempfile::tempdir().unwrap();
            let id = claimed(&mut Tracker::new(&mut opened(dir.path())), "Paint");
            let told = told(dir.path(), &[id, id], Until::First, |tracker, look| {
                if look == 2 {
                    moves(tracker, id);
                }
            });
            assert_eq!(told.waited.ended, Ended::NeedsSomebody, "{state}");
            assert_eq!(told.looks, 2, "{state}");
            assert_eq!(
                told.waited.human(),
                format!("unit 1 \"Paint\": {state}: no paint")
            );
        }
    }

    #[test]
    fn a_unit_put_back_into_the_queue_after_a_refused_landing_does_not_end_the_wait() {
        let dir = tempfile::tempdir().unwrap();
        let (id, candidate) = {
            let mut store = opened(dir.path());
            let mut tracker = Tracker::new(&mut store);
            let id = claimed(&mut tracker, "Paint");
            (id, landing(&mut tracker, id, 1))
        };
        let told = told(
            dir.path(),
            &[id],
            Until::First,
            |tracker, look| match look {
                1 => {
                    let refusal = serde_json::json!({ "refusal": "conflict" });
                    let unit = tracker
                        .refuse(id, candidate, &refusal, "it conflicts", at(4))
                        .unwrap();
                    assert_eq!(unit.state, machines::unit::State::Queued);
                }
                4 => {
                    let attempt = claim(tracker);
                    let again = landing(tracker, id, attempt);
                    tracker.land(id, again, "c2", at(5)).unwrap();
                }
                _ => {}
            },
        );
        assert_eq!((told.waited.ended, told.looks), (Ended::Done, 4));
        assert_eq!(told.waited.human(), "unit 1 \"Paint\": done: landed c2");
    }

    #[test]
    fn with_all_the_wait_goes_on_past_the_first_and_tells_both_the_landed_and_the_stuck_unit() {
        for (until, looks) in [(Until::First, 1), (Until::All, 3)] {
            let dir = tempfile::tempdir().unwrap();
            let ids = {
                let mut store = opened(dir.path());
                let mut tracker = Tracker::new(&mut store);
                [
                    claimed(&mut tracker, "Paint"),
                    claimed(&mut tracker, "Fold"),
                ]
            };
            let told = told(dir.path(), &ids, until, |tracker, look| match look {
                1 => drop(tracker.finish(ids[0], 1, "painted", at(4)).unwrap()),
                3 => drop(tracker.escalate(ids[1], 1, "it tears", at(5)).unwrap()),
                _ => {}
            });
            assert_eq!(told.looks, looks);
            let (ended, second) = match until {
                Until::First => (Ended::Done, "still going (claimed)"),
                Until::All => (Ended::NeedsSomebody, "stuck: it tears"),
            };
            assert_eq!(told.waited.ended, ended);
            assert_eq!(
                told.waited.human(),
                format!("unit 1 \"Paint\": done: painted\nunit 2 \"Fold\": {second}")
            );
        }
    }

    #[test]
    fn a_question_the_unit_asked_or_needs_ends_the_wait_with_its_options() {
        let option = |key: &str| QuestionOption {
            key: key.to_owned(),
            label: format!("Use {key}"),
            changes: format!("it dries {key}"),
        };
        for asks in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let id = claimed(&mut Tracker::new(&mut opened(dir.path())), "Paint");
            let told = told(dir.path(), &[id], Until::First, |tracker, _| {
                let new = NewQuestion {
                    title: "Which colour?",
                    detail: "Both are in the shed.",
                    options: &[option("red"), option("blue")],
                    default: Some("blue"),
                    asked_by: asks.then_some(AskedBy {
                        unit: id,
                        attempt: 1,
                    }),
                    blocks: if asks { &[] } else { &[id] },
                    ..NewQuestion::default()
                };
                tracker.add_question(&new, at(4)).unwrap();
            });
            assert_eq!((told.waited.ended, told.looks), (Ended::NeedsSomebody, 1));
            assert_eq!(
                told.waited.human(),
                "unit 1 \"Paint\": still going (claimed)\n\
                \x20 asks q:1: Which colour?\n\
                \x20   Both are in the shed.\n\
                \x20     red \"Use red\": it dries red\n\
                \x20     blue \"Use blue\": it dries blue (default)\n\
                \x20   answer it with `tracker answer q:1 KEY --note WHY`"
            );
        }
    }

    #[test]
    fn only_a_wait_that_begins_with_no_open_run_says_that_nothing_will_move_the_unit() {
        let dir = tempfile::tempdir().unwrap();
        let id = claimed(&mut Tracker::new(&mut opened(dir.path())), "Paint");
        let without = told(dir.path(), &[id], Until::First, |_, _| {});
        assert_eq!(without.waited.ended, Ended::TimeOver);
        assert_eq!(without.looks, LIMIT.as_secs());
        assert_eq!(without.said.len(), 1);
        assert!(
            without.said[0].contains("nothing will move unit 1 "),
            "{:?}",
            without.said
        );
        Runs::new(&mut opened(dir.path()))
            .up(
                &Up {
                    lanes: Some(1),
                    ..Up::default()
                },
                at(4),
            )
            .unwrap();
        let with = told(dir.path(), &[id], Until::First, |tracker, _| {
            drop(tracker.finish(id, 1, "", at(5)).unwrap());
        });
        assert_eq!((with.waited.ended, with.said.len()), (Ended::Done, 0));
        let there = told(dir.path(), &[id], Until::First, |_, _| {});
        assert_eq!((there.waited.ended, there.looks), (Ended::Done, 0));
    }
}
