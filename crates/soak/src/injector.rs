use std::io::Write;
use std::time::Instant;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use machines::fault::{Event, State};
use machines::{Machine, step};
use rusqlite::Connection;

use crate::Remote;
use crate::fault::{Inject, Injection, Run, Struck, Undo};
use crate::kill::Kills;
use crate::plan::{Plan, Planned};
use crate::recovery::{Recovery, Stood, Strike};
use crate::rig::Looks;

struct Turn<'a> {
    number: usize,
    planned: &'a Planned,
    run: &'a Run<'a>,
    lock: Option<Connection>,
    attempt: Option<u32>,
    function: &'a str,
    state: State,
    injected_at: Option<Instant>,
    found_instead: Option<&'static str>,
    stood: Option<Stood>,
    bound: Option<SignedDuration>,
    wall: &'a dyn Fn() -> Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Awaits {
    ItsStep,
    Undo,
    Nothing,
}

pub struct Injector<'a> {
    pub remote: Remote,
    turns: Vec<Turn<'a>>,
    store: Connection,
    looks: Looks,
    kills: Kills<'a>,
}

impl<'a> Injector<'a> {
    pub fn new(
        plan: &'a Plan,
        run: &'a Run<'a>,
        remote: Remote,
        function_of: impl Fn(i64) -> Option<&'a str>,
        store: Connection,
        wall: &'a dyn Fn() -> Timestamp,
        kills: Kills<'a>,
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
                    run,
                    function,
                    lock: None,
                    attempt: None,
                    state: State::INITIAL,
                    injected_at: None,
                    found_instead: None,
                    stood: None,
                    bound: planned.fault.bound()?,
                    wall,
                })
            })
            .collect::<anyhow::Result<_>>()?;
        let looks = Looks::of(run.root);
        if !turns.is_empty() {
            looks.count(0)?;
        }
        Ok(Injector {
            remote,
            turns,
            store,
            looks,
            kills,
        })
    }

    pub fn awaits(&self) -> Awaits {
        match self.turns.iter().find(|turn| !turn.state.is_final()) {
            Some(turn) if turn.state == State::Injected => Awaits::Undo,
            Some(_) => Awaits::ItsStep,
            None => Awaits::Nothing,
        }
    }

    pub fn look(&mut self, now: Instant, out: &mut dyn Write) -> anyhow::Result<()> {
        let Some(turn) = self.turns.iter_mut().find(|turn| !turn.state.is_final()) else {
            return Ok(());
        };
        if let Some(at) = turn.injected_at {
            return match &turn.planned.fault.undo {
                Some(undo) if now.saturating_duration_since(at) >= undo.after => {
                    turn.undoes(undo, &mut self.remote, out)
                }
                _ => Ok(()),
            };
        }
        let trigger = turn.planned.trigger;
        let injection = match turn.planned.fault.inject {
            Inject::Do(injects) => {
                let Some(step) = trigger.find(&self.store)? else {
                    return self.looks.one_more();
                };
                turn.attempt = Some(step.tag.attempt);
                turn.injects(injects, &mut self.remote, out)?
            }
            Inject::Kill(target) => {
                let Some(mut command) = self.kills.ready(&mut self.store, trigger, target)? else {
                    return self.looks.one_more();
                };
                let _span = tracing::info_span!(
                    "soak.kill",
                    fault = turn.number,
                    unit = trigger.unit,
                    step = trigger.step,
                    ?target,
                    ?command
                )
                .entered();
                turn.injects(
                    |_| (self.kills.run)(&mut command).map(|()| Injection::Done),
                    &mut self.remote,
                    out,
                )?
            }
        };
        if injection != Injection::Done {
            return self.looks.one_more();
        }
        turn.injected_at = Some(now);
        if self.turns.iter().all(|turn| turn.state != State::Planned) {
            self.looks.end()?;
        }
        Ok(())
    }

    pub fn recoveries(&self) -> anyhow::Result<Vec<Recovery>> {
        self.turns
            .iter()
            .enumerate()
            .map(|(index, turn)| {
                let next = self
                    .turns
                    .get(index + 1)
                    .and_then(|turn| turn.stood)
                    .map(|stood| stood.injected);
                Recovery::measure(turn.strike(&self.remote), &self.store, next, |commit| {
                    self.remote.was_removed(commit)
                })
            })
            .collect()
    }

    pub fn end(&mut self, out: &mut dyn Write) -> anyhow::Result<()> {
        for turn in &mut self.turns {
            if turn.state == State::Planned {
                turn.gives_up(out)?;
            } else if turn.state == State::Injected
                && let Some(undo) = &turn.planned.fault.undo
            {
                turn.undoes(undo, &mut self.remote, out)?;
            }
        }
        Ok(())
    }
}

impl Turn<'_> {
    fn strike(&self, remote: &Remote) -> Strike {
        Strike {
            number: self.number,
            fault: self.planned.fault.name,
            unit: self.planned.trigger.unit,
            removed: remote.removed_by(self.number).map(str::to_owned),
            bound: self.bound,
            stood: self.stood,
        }
    }

    fn injects(
        &mut self,
        inject: impl FnOnce(&mut Struck<'_>) -> anyhow::Result<Injection>,
        remote: &mut Remote,
        out: &mut dyn Write,
    ) -> anyhow::Result<Injection> {
        let fault = self.planned.fault;
        let (event, said) = match fault.undo {
            Some(_) => (Event::Inject, "injected"),
            None => (Event::Strike, "injected, with nothing to undo"),
        };
        let to = step(self.state, event)?;
        let injected = (self.wall)();
        let injection = inject(&mut self.struck(remote))
            .with_context(|| format!("cannot {event} {}", fault.name))?;
        if let Injection::NotYet { found } = injection {
            self.found_instead = Some(found);
            return Ok(injection);
        }
        self.state = to;
        self.stood = Some(Stood {
            injected,
            undone: None,
        });
        match remote.removed_by(self.number) {
            Some(commit) => self.says(&format!("{said}, removed {commit}"), out),
            None => self.says(said, out),
        }?;
        Ok(injection)
    }

    fn undoes(
        &mut self,
        undo: &Undo,
        remote: &mut Remote,
        out: &mut dyn Write,
    ) -> anyhow::Result<()> {
        let to = step(self.state, Event::Undo)?;
        let undone = (self.wall)();
        (undo.does)(&mut self.struck(remote))
            .with_context(|| format!("cannot {} {}", Event::Undo, self.planned.fault.name))?;
        self.state = to;
        if let Some(stood) = &mut self.stood {
            stood.undone = Some(undone);
        }
        self.says("undone", out)
    }

    fn gives_up(&mut self, out: &mut dyn Write) -> anyhow::Result<()> {
        self.state = step(self.state, Event::GiveUp)?;
        let trigger = self.planned.trigger;
        let why = match (self.planned.fault.inject, self.found_instead) {
            (Inject::Do(_), None) => format!("never injected, as the run never saw that {trigger}"),
            (Inject::Do(_), Some(found)) => {
                format!("never injected, as the run found {found} while {trigger}")
            }
            (Inject::Kill(_), _) => {
                format!("never injected, as the run never saw the target live while {trigger}")
            }
        };
        self.says(&why, out)
    }

    fn struck<'a>(&'a mut self, remote: &'a mut Remote) -> Struck<'a> {
        Struck {
            number: self.number,
            run: self.run,
            lock: &mut self.lock,
            function: self.function,
            remote,
            trigger: self.planned.trigger,
            attempt: self.attempt,
        }
    }

    fn says(&self, said: &str, out: &mut dyn Write) -> anyhow::Result<()> {
        writeln!(
            out,
            "fault {}, {}: {said}",
            self.number, self.planned.fault.name
        )?;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::Path;
    use std::time::Duration;

    use clap::Parser;

    use super::*;
    use crate::Options;
    use crate::fault::Fault;

    fn leaves_a_mark(struck: &mut Struck<'_>) -> anyhow::Result<Injection> {
        std::fs::write(struck.run.root.join(struck.function), "")?;
        Ok(Injection::Done)
    }

    static LEAVES_A_MARK: Fault = Fault {
        name: "mark",
        while_open: &["session"],
        record: "",
        inject: Inject::Do(leaves_a_mark),
        undo: Some(Undo {
            after: Duration::from_secs(2),
            does: |struck| Ok(std::fs::remove_file(struck.run.root.join(struck.function))?),
        }),
    };

    static KILLS: Fault = Fault {
        name: "kill",
        while_open: &["session"],
        record: "recovers_within = \"5s\"",
        inject: Inject::Do(leaves_a_mark),
        undo: None,
    };

    fn no_kills(os: &os::Scripted) -> Kills<'_> {
        Kills {
            jobs: "wf-00000001-",
            os,
            run: &|_| panic!("no service to kill"),
        }
    }

    fn run_in(root: &Path) -> Run<'_> {
        Run {
            root,
            repo: root.join("repo"),
            database: root.join("state.db"),
            up: &|| panic!("these faults run no up"),
        }
    }

    fn wall() -> Timestamp {
        Timestamp::from_second(1_800_000_000).unwrap()
    }

    fn git(root: &Path, args: &[&str]) -> String {
        let said = crate::rig::said_by(
            std::process::Command::new("git")
                .current_dir(root)
                .args([
                    "-c",
                    "user.name=soak",
                    "-c",
                    "user.email=soak@localhost",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args),
        )
        .unwrap();
        String::from_utf8(said).unwrap().trim().to_owned()
    }

    pub(crate) fn remote(root: &Path) -> Remote {
        git(root, &["init", "-q", "-b", "default", "repo"]);
        git(
            root,
            &["-C", "repo", "commit", "--allow-empty", "-m", "seed"],
        );
        git(root, &["clone", "-q", "--bare", "repo", "origin.git"]);
        Remote::just_seeded(&root.join("origin.git")).unwrap()
    }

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
    fn the_plan_puts_the_remote_back_on_time_or_when_the_run_ends_early() {
        let options =
            Options::parse_from(["soak", "--function", "clamp", "--faults", "remote-away"]);
        let plan = options.plan().unwrap();
        let after = plan.faults[0].fault.undo.as_ref().unwrap().after;
        for early in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let store = store_with_two_open_sessions(root);
            let os = os::Scripted::new();
            let run = run_in(root);
            let mut injector = Injector::new(
                &plan,
                &run,
                remote(root),
                function_of,
                store,
                &wall,
                no_kills(&os),
            )
            .unwrap();
            let origin = root.join("origin.git");
            let (start, mut out) = (beginning(), Vec::new());
            injector.look(start, &mut out).unwrap();
            injector.look(start + after / 2, &mut out).unwrap();
            assert!(
                !origin.exists(),
                "keep the remote away for the planned time"
            );
            if early {
                injector.end(&mut out).unwrap();
            } else {
                injector.look(start + after, &mut out).unwrap();
            }
            assert!(
                !root.join("remote-away").exists(),
                "clear the worker flag on undo"
            );
            assert!(origin.exists(), "put the remote back when the fault ends");
        }
    }

    #[test]
    fn repeated_rewinds_report_their_own_tip_and_accept_guard_stops_for_each_others_tip() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let options = Options::parse_from([
            "soak",
            "--function",
            "clamp",
            "--function",
            "roman",
            "--faults",
            "remote-rewound,remote-rewound",
        ]);
        let plan = options.plan().unwrap();
        let store = store_with_two_open_sessions(root);
        let os = os::Scripted::new();
        let run = run_in(root);
        let mut injector = Injector::new(
            &plan,
            &run,
            remote(root),
            function_of,
            store,
            &wall,
            no_kills(&os),
        )
        .unwrap();
        let repo = root.join("repo");
        let [one, two] = ["one", "two"].map(|name| {
            git(&repo, &["commit", "--allow-empty", "-m", name]);
            git(&repo, &["push", "-q", "../origin.git", "HEAD"]);
            git(&repo, &["rev-parse", "HEAD"])
        });
        let mut out = Vec::new();
        injector.look(beginning(), &mut out).unwrap();
        injector.look(beginning(), &mut out).unwrap();
        injector.end(&mut out).unwrap();
        let mut store =
            store::Store::open(&root.join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
        let mut tracker = tracker::Tracker::new(&mut store);
        for (planned, other_tip) in plan.faults.iter().zip([&one, &two]) {
            tracker
                .escalate_with_cause(
                    tracker::UnitId(planned.trigger.unit),
                    1,
                    &format!("dropped\n{other_tip} another landing"),
                    tracker::Cause::brings_back(),
                    wall(),
                )
                .unwrap();
        }
        let recoveries = injector.recoveries().unwrap();
        assert_eq!(recoveries.len(), 2);
        for (recovery, tip) in recoveries.iter().zip([two, one]) {
            assert!(
                !recovery.fails(),
                "accept a guard stop naming the other rewind's tip: {recovery}"
            );
            assert!(
                recovery.to_string().contains(&format!("removed {tip}")),
                "{recovery}"
            );
        }
    }

    #[test]
    fn faults_stand_one_at_a_time_for_their_length_and_in_the_order_of_the_plan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let plan = Plan::draw(1, &[LEAVES_A_MARK, LEAVES_A_MARK], &[1, 2]).unwrap();
        let store = store_with_two_open_sessions(root);
        let os = os::Scripted::new();
        let run = run_in(root);
        let mut injector = Injector::new(
            &plan,
            &run,
            remote(root),
            function_of,
            store,
            &wall,
            no_kills(&os),
        )
        .unwrap();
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
    fn a_fault_that_stands_awaits_its_undo_so_the_rig_asks_nothing_of_the_store_until_then() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let plan = Plan::draw(1, &[LEAVES_A_MARK], &[1]).unwrap();
        let store = store_with_two_open_sessions(root);
        let os = os::Scripted::new();
        let run = run_in(root);
        let mut injector = Injector::new(
            &plan,
            &run,
            remote(root),
            function_of,
            store,
            &wall,
            no_kills(&os),
        )
        .unwrap();
        let start = beginning();
        assert_eq!(injector.awaits(), Awaits::ItsStep);
        let mut awaits_after = |seconds| {
            let now = start + Duration::from_secs(seconds);
            injector.look(now, &mut Vec::new()).unwrap();
            injector.awaits()
        };
        assert_eq!(awaits_after(0), Awaits::Undo);
        assert_eq!(awaits_after(1), Awaits::Undo);
        assert_eq!(awaits_after(2), Awaits::Nothing);
    }

    #[test]
    fn a_run_that_ends_undoes_the_fault_that_stands_and_says_which_was_never_met() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let plan = Plan::draw(1, &[LEAVES_A_MARK, LEAVES_A_MARK], &[2, 3]).unwrap();
        let store = store_with_two_open_sessions(root);
        let os = os::Scripted::new();
        let run = run_in(root);
        let mut injector = Injector::new(
            &plan,
            &run,
            remote(root),
            function_of,
            store,
            &wall,
            no_kills(&os),
        )
        .unwrap();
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

    #[test]
    fn a_fault_with_nothing_to_undo_is_over_at_once_and_is_measured_from_its_injection() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let plan = Plan::draw(1, &[KILLS, KILLS], &[1, 3]).unwrap();
        let store = store_with_two_open_sessions(root);
        let os = os::Scripted::new();
        let run = run_in(root);
        let mut injector = Injector::new(
            &plan,
            &run,
            remote(root),
            function_of,
            store,
            &wall,
            no_kills(&os),
        )
        .unwrap();
        let mut out = Vec::new();
        injector.look(beginning(), &mut out).unwrap();
        injector.end(&mut out).unwrap();
        assert!(root.join("one").exists());
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "fault 1, kill: injected, with nothing to undo\nfault 2, kill: never injected, as the run never saw that unit 3 has its session step open\n"
        );
        store::Store::open(&root.join("state.db"), uuid::Uuid::from_u128(1))
            .unwrap()
            .sql()
            .unwrap()
            .execute(
                "INSERT INTO transition (machine, subject, at, from_state, event, to_state, actor)
                 VALUES ('unit', 1, ?1, 'queued', 'claim', 'claimed', 'lane-1')",
                [wall().as_millisecond() + 9000],
            )
            .unwrap();
        let lines: Vec<String> = injector
            .recoveries()
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            lines,
            [
                "fault 1, kill on unit 1: injected at 2027-01-15T08:00:00Z, nothing to undo, slow: recovered after 9s, past its bound of 5s",
                "fault 2, kill on unit 3: never injected",
            ]
        );
    }
}
