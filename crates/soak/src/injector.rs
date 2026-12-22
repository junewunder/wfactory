use std::io::Write;
use std::path::Path;
use std::time::Instant;

use anyhow::Context;
use machines::fault::{Event, State};
use machines::{Machine, step};
use rusqlite::Connection;

use crate::fault::Struck;
use crate::plan::{Plan, Planned};
use crate::rig::Looks;

struct Turn<'a> {
    number: usize,
    planned: &'a Planned,
    struck: Struck<'a>,
    state: State,
    injected_at: Option<Instant>,
}

pub struct Injector<'a> {
    turns: Vec<Turn<'a>>,
    store: Connection,
    looks: Looks,
}

impl<'a> Injector<'a> {
    pub fn new(
        plan: &'a Plan,
        root: &'a Path,
        function_of: impl Fn(i64) -> Option<&'a str>,
        store: Connection,
    ) -> anyhow::Result<Injector<'a>> {
        let turns: Vec<Turn<'_>> = plan
            .faults
            .iter()
            .enumerate()
            .map(|(at, planned)| {
                let unit = planned.trigger.unit;
                let function = function_of(unit)
                    .with_context(|| format!("a fault is planned for unit {unit}, never filed"))?;
                Ok(Turn {
                    number: at + 1,
                    planned,
                    struck: Struck { root, function },
                    state: State::INITIAL,
                    injected_at: None,
                })
            })
            .collect::<anyhow::Result<_>>()?;
        let looks = Looks::of(root);
        if !turns.is_empty() {
            looks.count(0)?;
        }
        Ok(Injector {
            turns,
            store,
            looks,
        })
    }

    pub fn look(&mut self, now: Instant, out: &mut dyn Write) -> anyhow::Result<()> {
        let Some(turn) = self.turns.iter_mut().find(|turn| !turn.state.is_final()) else {
            return Ok(());
        };
        match turn.injected_at {
            Some(at) if now.saturating_duration_since(at) >= turn.planned.fault.lasts => {
                turn.moves(Event::Undo, out)
            }
            Some(_) => Ok(()),
            None if turn.planned.trigger.is_met(&self.store)? => {
                turn.moves(Event::Inject, out)?;
                turn.injected_at = Some(now);
                if self.turns.iter().all(|turn| turn.state != State::Planned) {
                    self.looks.end()?;
                }
                Ok(())
            }
            None => self.looks.one_more(),
        }
    }

    pub fn end(&mut self, out: &mut dyn Write) -> anyhow::Result<()> {
        for turn in &mut self.turns {
            match turn.state {
                State::Planned => turn.moves(Event::GiveUp, out)?,
                State::Injected => turn.moves(Event::Undo, out)?,
                State::Undone | State::NeverMet => {}
            }
        }
        Ok(())
    }
}

impl Turn<'_> {
    fn moves(&mut self, event: Event, out: &mut dyn Write) -> anyhow::Result<()> {
        let to = step(self.state, event)?;
        let Planned { fault, trigger } = self.planned;
        let does = match event {
            Event::Inject => Some(fault.inject),
            Event::Undo => Some(fault.undo),
            Event::GiveUp => None,
        };
        if let Some(does) = does {
            does(&self.struck).with_context(|| format!("cannot {event} {}", fault.name))?;
        }
        self.state = to;
        let said = match to {
            State::NeverMet => format!("never injected, as the run never saw that {trigger}"),
            State::Planned | State::Injected | State::Undone => to.to_string(),
        };
        writeln!(out, "fault {}, {}: {said}", self.number, fault.name)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::fault::Fault;

    static LEAVES_A_MARK: Fault = Fault {
        name: "mark",
        while_open: &["session"],
        lasts: Duration::from_secs(2),
        inject: |struck| std::fs::write(struck.root.join(struck.function), ""),
        undo: |struck| std::fs::remove_file(struck.root.join(struck.function)),
    };

    fn store_with_two_open_sessions(root: &Path) -> Connection {
        let store = store::Store::open(&root.join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
        store
            .sql()
            .unwrap()
            .execute_batch(
                "INSERT INTO unit (id, title, state, attempt, holder, lease_until, created_at)
                 VALUES (1, 'One', 'claimed', 1, 'lane-1', 9000, 1), (2, 'Two', 'claimed', 1, 'lane-2', 9000, 1);
                 INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (1, 1, 0, 'session', '{}', 1), (2, 1, 0, 'session', '{}', 1);",
            )
            .unwrap();
        store.read_only().unwrap()
    }

    fn function_of<'a>(unit: i64) -> Option<&'a str> {
        [(1, "one"), (2, "two"), (3, "three")]
            .into_iter()
            .find_map(|(id, function)| (id == unit).then_some(function))
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "an Instant has no other beginning; the test only adds to it"
    )]
    fn beginning() -> Instant {
        Instant::now()
    }

    #[test]
    fn faults_stand_one_at_a_time_for_their_length_and_in_the_order_of_the_plan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let plan = Plan::draw(1, &[&LEAVES_A_MARK, &LEAVES_A_MARK], &[1, 2]).unwrap();
        let store = store_with_two_open_sessions(root);
        let mut injector = Injector::new(&plan, root, function_of, store).unwrap();
        let (start, mut out) = (beginning(), Vec::new());
        let mut standing_after = |seconds| {
            let now = start + Duration::from_secs(seconds);
            injector.look(now, &mut out).unwrap();
            ["one", "two"].map(|function| root.join(function).exists())
        };
        assert_eq!(standing_after(0), [true, false]);
        assert_eq!(standing_after(1), [true, false]);
        assert_eq!(standing_after(2), [false, false]);
        assert_eq!(standing_after(3), [false, true]);
        assert_eq!(standing_after(5), [false, false]);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "fault 1, mark: injected\nfault 1, mark: undone\nfault 2, mark: injected\nfault 2, mark: undone\n"
        );
    }

    #[test]
    fn a_run_that_ends_undoes_the_fault_that_stands_and_says_which_was_never_met() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let plan = Plan::draw(1, &[&LEAVES_A_MARK, &LEAVES_A_MARK], &[2, 3]).unwrap();
        let store = store_with_two_open_sessions(root);
        let mut injector = Injector::new(&plan, root, function_of, store).unwrap();
        let mut out = Vec::new();
        injector.look(beginning(), &mut out).unwrap();
        assert!(root.join("two").exists());
        injector.end(&mut out).unwrap();
        assert!(!root.join("two").exists());
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "fault 1, mark: injected\nfault 1, mark: undone\nfault 2, mark: never injected, as the run never saw that unit 3 has its session step open\n"
        );
    }
}
