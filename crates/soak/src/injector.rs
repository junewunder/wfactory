use std::io::Write;
use std::process::Command;
use std::time::Instant;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use machines::fault::{Event, State};
use machines::{Machine, step};
use rusqlite::Connection;

use crate::fault::{Inject, Injection, Injects, Run, Struck, Undo};
use crate::kill::{Kills, Target};
use crate::plan::{Entry, Half, Number, Plan, Planned};
use crate::recovery::{Recovery, Stood, Strike};
use crate::rig::Looks;

struct Turn<'a> {
    number: Number,
    planned: &'a Planned,
    struck: Struck<'a>,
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
    ItsStepBeforeAnUndo,
    Undo,
    Nothing,
}

impl Awaits {
    pub fn while_a_fault_stands(self) -> bool {
        matches!(self, Awaits::ItsStepBeforeAnUndo | Awaits::Undo)
    }
}

struct Round<'a> {
    first: Turn<'a>,
    second: Option<Turn<'a>>,
    strikes_in_one_look: bool,
}

enum Blow {
    Do(Injects),
    Kill { target: Target, command: Command },
}

pub struct Injector<'a> {
    rounds: Vec<Round<'a>>,
    store: Connection,
    looks: Looks,
    counts_looks: bool,
    kills: Kills<'a>,
}

impl<'a> Injector<'a> {
    pub fn new(
        plan: &'a Plan,
        run: &'a Run<'a>,
        function_of: impl Fn(i64) -> Option<&'a str>,
        store: Connection,
        wall: &'a dyn Fn() -> Timestamp,
        kills: Kills<'a>,
    ) -> anyhow::Result<Injector<'a>> {
        let turn = |number, planned: &'a Planned| {
            let unit = planned.trigger.unit;
            let function = function_of(unit)
                .with_context(|| format!("a fault is planned for unit {unit}, never filed"))?;
            anyhow::Ok(Turn {
                number,
                planned,
                struck: Struck {
                    run,
                    function,
                    trigger: planned.trigger,
                    attempt: None,
                    lock: None,
                },
                state: State::INITIAL,
                injected_at: None,
                found_instead: None,
                stood: None,
                bound: planned.fault.bound()?,
                wall,
            })
        };
        let rounds: Vec<Round<'_>> = (1..)
            .zip(&plan.entries)
            .map(|(entry, planned)| {
                let Entry { first, second } = planned;
                let half = |half| Number {
                    entry,
                    half: second.is_some().then_some(half),
                };
                Ok(Round {
                    first: turn(half(Half::First), first)?,
                    second: second
                        .as_ref()
                        .map(|second| turn(half(Half::Second), second))
                        .transpose()?,
                    strikes_in_one_look: planned.shares_its_step(),
                })
            })
            .collect::<anyhow::Result<_>>()?;
        let looks = Looks::of(run.root);
        let counts_looks = !rounds.is_empty();
        if counts_looks {
            looks.count(0)?;
        }
        Ok(Injector {
            rounds,
            store,
            looks,
            counts_looks,
            kills,
        })
    }

    pub fn awaits(&self) -> Awaits {
        let Some(round) = self.rounds.iter().find(|round| !round.has_struck()) else {
            return Awaits::Nothing;
        };
        let any = |state| round.turns().any(|turn| turn.state == state);
        match (any(State::Planned), any(State::Injected)) {
            (true, true) => Awaits::ItsStepBeforeAnUndo,
            (true, false) => Awaits::ItsStep,
            (false, _) => Awaits::Undo,
        }
    }

    pub fn look(&mut self, now: Instant, out: &mut dyn Write) -> anyhow::Result<()> {
        let Some(round) = self.rounds.iter_mut().find(|round| !round.is_over(now)) else {
            return Ok(());
        };
        round.gives_up_a_second_too_late(now, out)?;
        for turn in round.turns_mut() {
            turn.undoes_once_past(now, out)?;
        }
        if !round.strikes_what_is_ready(now, &mut self.store, &self.kills, out)? {
            return self.looks.one_more();
        }
        self.looks_no_more_once_none_is_planned()
    }

    fn looks_no_more_once_none_is_planned(&mut self) -> anyhow::Result<()> {
        let mut turns = self.rounds.iter().flat_map(Round::turns);
        if self.counts_looks && turns.all(|turn| turn.state != State::Planned) {
            self.looks.end()?;
            self.counts_looks = false;
        }
        Ok(())
    }

    pub fn recoveries(&self) -> anyhow::Result<Vec<Recovery>> {
        self.rounds
            .iter()
            .flat_map(Round::strikes)
            .map(|strike| Recovery::measure(strike, &self.store))
            .collect()
    }

    pub fn end(&mut self, out: &mut dyn Write) -> anyhow::Result<()> {
        for round in &mut self.rounds {
            let when = if round.strikes_in_one_look {
                " with both faults of its pair ready to strike"
            } else {
                ""
            };
            for turn in round.turns_mut() {
                if turn.state == State::Planned {
                    turn.gives_up(when, out)?;
                } else if turn.state == State::Injected
                    && let Some(undo) = &turn.planned.fault.undo
                {
                    turn.undoes(undo, out)?;
                }
            }
        }
        Ok(())
    }
}

impl<'a> Round<'a> {
    fn turns(&self) -> impl Iterator<Item = &Turn<'a>> {
        std::iter::once(&self.first).chain(&self.second)
    }

    fn turns_mut(&mut self) -> impl Iterator<Item = &mut Turn<'a>> {
        std::iter::once(&mut self.first).chain(&mut self.second)
    }

    fn has_struck(&self) -> bool {
        self.turns().all(|turn| turn.state.is_final())
    }

    fn is_over(&self, now: Instant) -> bool {
        let still_active = |turn: &Turn<'_>| turn.injected_at.is_some() && !turn.is_past(now);
        self.has_struck() && (self.second.is_none() || !self.turns().any(still_active))
    }

    fn strikes_what_is_ready(
        &mut self,
        now: Instant,
        store: &mut Connection,
        kills: &Kills<'_>,
        out: &mut dyn Write,
    ) -> anyhow::Result<bool> {
        let in_one_look = self.strikes_in_one_look;
        let mut ready = Vec::new();
        for turn in self.turns_mut().filter(|turn| turn.state == State::Planned) {
            let Some(blow) = turn.readies(store, kills)? else {
                return Ok(false);
            };
            if in_one_look {
                ready.push((turn, blow));
            } else if turn.strikes(blow, now, kills, out)? != Injection::Done {
                return Ok(false);
            }
        }
        for (turn, blow) in ready {
            if turn.strikes(blow, now, kills, out)? != Injection::Done {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn gives_up_a_second_too_late(
        &mut self,
        now: Instant,
        out: &mut dyn Write,
    ) -> anyhow::Result<()> {
        match &mut self.second {
            Some(second) if second.state == State::Planned && self.first.is_past(now) => second
                .gives_up(
                    &format!(" before fault {} was over", self.first.number),
                    out,
                ),
            _ => Ok(()),
        }
    }

    fn strikes(&self) -> Vec<Strike> {
        let over = |turn: &Turn<'_>| turn.stood.map(|stood| stood.over());
        let pair_over = self
            .second
            .as_ref()
            .and_then(|second| Some(over(&self.first)?.max(over(second)?)));
        self.turns().map(|turn| turn.strike(pair_over)).collect()
    }
}

impl Turn<'_> {
    fn is_past(&self, now: Instant) -> bool {
        self.injected_at
            .is_some_and(|at| now.saturating_duration_since(at) >= self.planned.fault.active_for())
    }

    fn undoes_once_past(&mut self, now: Instant, out: &mut dyn Write) -> anyhow::Result<()> {
        match &self.planned.fault.undo {
            Some(undo) if self.state == State::Injected && self.is_past(now) => {
                self.undoes(undo, out)
            }
            _ => Ok(()),
        }
    }

    fn readies(
        &mut self,
        store: &mut Connection,
        kills: &Kills<'_>,
    ) -> anyhow::Result<Option<Blow>> {
        let trigger = self.planned.trigger;
        let fault = self.planned.fault;
        let injects = match fault.inject {
            Inject::Kill(target) => {
                return Ok(kills
                    .ready(store, trigger, target)?
                    .map(|command| Blow::Kill { target, command }));
            }
            Inject::Do(injects) | Inject::OnDisk { injects, .. } => injects,
        };
        let Some(step) = trigger.find(store)? else {
            return Ok(None);
        };
        self.struck.attempt = Some(step.tag.attempt);
        if let Inject::OnDisk { hindered, .. } = fault.inject {
            self.found_instead = hindered(&self.struck)
                .with_context(|| format!("cannot tell whether {} can strike", fault.name))?;
            if self.found_instead.is_some() {
                return Ok(None);
            }
        }
        Ok(Some(Blow::Do(injects)))
    }

    fn strikes(
        &mut self,
        blow: Blow,
        now: Instant,
        kills: &Kills<'_>,
        out: &mut dyn Write,
    ) -> anyhow::Result<Injection> {
        let injection = match blow {
            Blow::Do(injects) => self.injects(injects, out)?,
            Blow::Kill {
                target,
                mut command,
            } => {
                let trigger = self.planned.trigger;
                let _span = tracing::info_span!(
                    "soak.kill",
                    fault = %self.number,
                    unit = trigger.unit,
                    step = trigger.step,
                    ?target,
                    ?command
                )
                .entered();
                self.injects(|_| (kills.run)(&mut command).map(|()| Injection::Done), out)?
            }
        };
        if injection == Injection::Done {
            self.injected_at = Some(now);
        }
        Ok(injection)
    }

    fn strike(&self, pair_over: Option<Timestamp>) -> Strike {
        Strike {
            number: self.number,
            fault: self.planned.fault.name,
            unit: self.planned.trigger.unit,
            bound: self.bound,
            stood: self.stood,
            pair_over,
        }
    }

    fn injects(
        &mut self,
        inject: impl FnOnce(&mut Struck<'_>) -> anyhow::Result<Injection>,
        out: &mut dyn Write,
    ) -> anyhow::Result<Injection> {
        let fault = self.planned.fault;
        let (event, said) = match fault.undo {
            Some(_) => (Event::Inject, "injected"),
            None => (Event::Strike, "injected, with nothing to undo"),
        };
        let to = step(self.state, event)?;
        let injected = (self.wall)();
        let injection =
            inject(&mut self.struck).with_context(|| format!("cannot {event} {}", fault.name))?;
        if let Injection::NotYet { found } = injection {
            self.found_instead = Some(found);
            return Ok(injection);
        }
        self.state = to;
        self.stood = Some(Stood {
            injected,
            undone: None,
        });
        self.says(said, out)?;
        Ok(injection)
    }

    fn undoes(&mut self, undo: &Undo, out: &mut dyn Write) -> anyhow::Result<()> {
        let to = step(self.state, Event::Undo)?;
        let undone = (self.wall)();
        (undo.does)(&mut self.struck)
            .with_context(|| format!("cannot {} {}", Event::Undo, self.planned.fault.name))?;
        self.state = to;
        if let Some(stood) = &mut self.stood {
            stood.undone = Some(undone);
        }
        self.says("undone", out)
    }

    fn gives_up(&mut self, when: &str, out: &mut dyn Write) -> anyhow::Result<()> {
        self.state = step(self.state, Event::GiveUp)?;
        let trigger = self.planned.trigger;
        let why = match (self.planned.fault.inject, self.found_instead) {
            (Inject::Kill(_), _) => {
                format!(
                    "never injected, as the run never saw the target live while {trigger}{when}"
                )
            }
            (_, None) => format!("never injected, as the run never saw that {trigger}{when}"),
            (_, Some(found)) => {
                format!("never injected, as the run found {found} while {trigger}")
            }
        };
        self.says(&why, out)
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
mod tests {
    use std::cell::Cell;
    use std::collections::BTreeSet;
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use super::*;
    use crate::fault::{FAULTS, Fault, Reach};
    use crate::pairs::{Candidates, overlap};
    use crate::plan::StepOpen;
    use crate::rig::WORKER_FAILS;
    use crate::service_manager::STARTS_REFUSED;

    fn leaves_a_mark(struck: &mut Struck<'_>) -> anyhow::Result<Injection> {
        std::fs::write(struck.run.root.join(struck.function), "")?;
        Ok(Injection::Done)
    }

    static LEAVES_A_MARK: Fault = Fault {
        name: "mark",
        reach: Reach::ItsUnit,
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
        reach: Reach::ItsUnit,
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
        let plan = Plan::draw(1, &[LEAVES_A_MARK, LEAVES_A_MARK], &[1, 2]).unwrap();
        let store = store_with_two_open_sessions(root);
        let os = os::Scripted::new();
        let run = run_in(root);
        let mut injector =
            Injector::new(&plan, &run, function_of, store, &wall, no_kills(&os)).unwrap();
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

    static LEAVES_ANOTHER_MARK: Fault = Fault {
        name: "another mark",
        inject: Inject::Do(|_| Ok(Injection::Done)),
        undo: Some(Undo {
            after: Duration::from_secs(7),
            does: |_| Ok(()),
        }),
        ..LEAVES_A_MARK
    };

    struct Timeline {
        pairs: Vec<[Option<Stood>; 2]>,
        said: String,
    }

    impl Timeline {
        fn laid_out(plan: &Plan, opens: impl Fn(u64, &Connection)) -> Timeline {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let store = store_with_two_open_sessions(root);
            let writer = Connection::open(root.join("state.db")).unwrap();
            let os = os::Scripted::new();
            let run = run_in(root);
            let passed = Cell::new(0);
            let wall = || wall() + SignedDuration::from_millis(passed.get());
            let mut injector =
                Injector::new(plan, &run, function_of, store, &wall, no_kills(&os)).unwrap();
            let (start, mut out) = (beginning(), Vec::new());
            for tick in 0..400 {
                passed.set(tick * 250);
                let now = start + Duration::from_millis(tick.unsigned_abs() * 250);
                opens(tick.unsigned_abs() * 250, &writer);
                injector.look(now, &mut out).unwrap();
                if injector.awaits() == Awaits::Nothing {
                    break;
                }
            }
            injector.end(&mut out).unwrap();
            Timeline {
                pairs: injector
                    .rounds
                    .iter()
                    .map(|round| [round.first.stood, round.second.as_ref().unwrap().stood])
                    .collect(),
                said: String::from_utf8(out).unwrap(),
            }
        }

        fn has_a_moment_with_both_active_in_each_pair(&self) -> bool {
            self.pairs.iter().all(|pair| match pair {
                [Some(first), Some(second)] => overlap(first, second).unwrap().is_some(),
                _ => false,
            })
        }
    }

    fn pairs_of(seed: u64, pairs: usize, faults: &[Fault], units: &[i64]) -> Plan {
        Plan::draw_pairs(seed, pairs, Candidates::among(faults).unwrap(), units).unwrap()
    }

    #[test]
    fn every_pair_has_a_moment_with_both_faults_active_and_ends_before_the_next_begins() {
        let faults = [LEAVES_A_MARK, LEAVES_ANOTHER_MARK, KILLS];
        for seed in 0..30 {
            let plan = pairs_of(seed, 4, &faults, &[1, 2]);
            let timeline = Timeline::laid_out(&plan, |_, _| ());
            assert!(
                timeline.has_a_moment_with_both_active_in_each_pair(),
                "{plan}{}",
                timeline.said
            );
            for pair in timeline.pairs.windows(2) {
                let next = pair[1][0].unwrap().injected;
                for stood in pair[0].iter().flatten() {
                    assert!(
                        stood.active_until().unwrap() <= next,
                        "three faults are active at once: {plan}{}",
                        timeline.said
                    );
                }
            }
        }
    }

    fn store_with_a_step_open_and_no_job_yet(root: &Path, step: &str, landing: bool) -> Connection {
        let store = store::Store::open(&root.join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
        let sql = store.sql().unwrap();
        sql.execute_batch(
            "INSERT INTO run (id, started_at, upped_at, lanes, grace_ms) VALUES (1, 1, 1, 1, 0);
             INSERT INTO unit (id, title, state, attempt, holder, lease_until, created_at)
             VALUES (1, 'One', 'claimed', 1, 'lane-1', 9000, 1);
             INSERT INTO job (id, name, tag, state, spec, launched_at)
             VALUES (1, 'wf-00000001-1', 'run1.m0.n1', 'running', '{}', 1),
                    (2, 'wf-00000001-2', 'run1.m1.n1', 'running', '{}', 1);",
        )
        .unwrap();
        sql.execute(
            "INSERT INTO branch (unit, name) VALUES (1, ?1 || 'one')",
            [tracker::BRANCH_PREFIX],
        )
        .unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             VALUES (1, 1, 0, ?1, '{}', 1)",
            [step],
        )
        .unwrap();
        if landing {
            sql.execute_batch(
                "INSERT INTO candidate (id, unit, attempt, commit_sha, base, handed_at, checked, checks)
                 VALUES (1, 1, 1, 'head', 'base', 2, '{}', '[]');
                 UPDATE unit SET state = 'landing', candidate = 1, holder = NULL, lease_until = NULL;",
            )
            .unwrap();
        }
        store.read_only().unwrap()
    }

    fn tree_of_unit_1(root: &Path) -> PathBuf {
        lane::work_tree(root, tracker::UnitId(1), 1)
    }

    fn begins_a_repo_in(dir: &Path) {
        let began = Command::new("git").args(["init", "-q"]).arg(dir).status();
        assert!(began.unwrap().success());
    }

    fn starts_the_steps_job(root: &Path, writer: &Connection) -> bool {
        let version: i64 = writer
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        version == store::SCHEMA_VERSION
            && ![STARTS_REFUSED, WORKER_FAILS]
                .iter()
                .any(|flag| root.join(flag).exists())
            && writer
                .execute(
                    "INSERT INTO job (id, name, tag, state, spec, launched_at)
                     VALUES (3, 'wf-00000001-3', 't1.a1.s0', 'running', '{}', 2)",
                    [],
                )
                .is_ok()
    }

    fn strikes_of_a_pair_whose_job_starts_after_its_step_opens(plan: &Plan) -> [Option<Stood>; 2] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("held")).unwrap();
        for repo in [root.join("repo"), tree_of_unit_1(root)] {
            begins_a_repo_in(&repo);
        }
        let entry = &plan.entries[0];
        let landing = [&entry.first, entry.second.as_ref().unwrap()]
            .iter()
            .any(|planned| planned.fault.name == "kill-lander");
        let store = store_with_a_step_open_and_no_job_yet(root, entry.first.trigger.step, landing);
        let mut writer = Connection::open(root.join("state.db")).unwrap();
        writer.busy_handler(Some(|_| false)).unwrap();
        let os = os::Scripted::new();
        for name in [
            "wf-keeper-00000001",
            "wf-00000001-1",
            "wf-00000001-2",
            "wf-00000001-3",
        ] {
            let live = os::Observed::Running {
                pid: 123,
                memory_in_use: None,
            };
            os.set(&os::JobName::new(name).unwrap(), live);
        }
        let killed = Cell::new(false);
        let kills = Kills {
            jobs: "wf-00000001-",
            os: &os,
            run: &|command| {
                let of_the_keeper = |arg: &OsStr| arg == "wf-keeper-00000001.service";
                killed.set(killed.get() || !command.get_args().any(of_the_keeper));
                Ok(())
            },
        };
        let run = Run {
            up: &|| Ok(()),
            ..run_in(root)
        };
        let passed = Cell::new(0);
        let wall = || wall() + SignedDuration::from_secs(passed.get());
        let mut injector = Injector::new(plan, &run, function_of, store, &wall, kills).unwrap();
        let (start, mut has_job) = (beginning(), false);
        for second in 0..60 {
            passed.set(second);
            if second > 0 && !has_job && !killed.get() {
                has_job = starts_the_steps_job(root, &writer);
            }
            let now = start + Duration::from_secs(second.unsigned_abs());
            injector.look(now, &mut Vec::new()).unwrap();
        }
        let round = &injector.rounds[0];
        [round.first.stood, round.second.as_ref().unwrap().stood]
    }

    #[test]
    fn a_kill_of_a_steps_job_overlaps_every_fault_it_shares_the_step_with_though_the_job_starts_later()
     {
        let candidates = Candidates::among(FAULTS).unwrap();
        let mut laid_out = BTreeSet::new();
        let mut paired = BTreeSet::new();
        for seed in 0..1000 {
            let plan = Plan::draw_pairs(seed, 1, candidates.clone(), &[1]).unwrap();
            let entry = &plan.entries[0];
            let names = [
                entry.first.fault.name,
                entry.second.as_ref().unwrap().fault.name,
            ];
            let kills_a_job = names
                .iter()
                .any(|name| name.starts_with("kill-") && name.ends_with("-job"));
            if !kills_a_job || !entry.shares_its_step() || !laid_out.insert(entry.to_string()) {
                continue;
            }
            paired.extend(names);
            let [Some(first), Some(second)] =
                strikes_of_a_pair_whose_job_starts_after_its_step_opens(&plan)
            else {
                panic!("one of the two never struck: {plan}");
            };
            assert!(overlap(&first, &second).unwrap().is_some(), "{plan}");
            assert_eq!(first.injected, second.injected, "{plan}");
        }
        assert_eq!(
            paired,
            FAULTS
                .iter()
                .map(|fault| fault.name)
                .collect::<BTreeSet<_>>(),
            "every fault of the rig meets the kill of a job"
        );
    }

    #[test]
    fn a_pair_whose_job_never_starts_strikes_with_neither_fault_and_says_both_were_awaited() {
        let kill = crate::fault::named("kill-session-job@session").unwrap();
        let plan = pairs_of(1, 1, &[kill, LEAVES_A_MARK], &[1]);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let store = store_with_a_step_open_and_no_job_yet(root, "session", false);
        let os = os::Scripted::new();
        let run = run_in(root);
        let mut injector =
            Injector::new(&plan, &run, function_of, store, &wall, no_kills(&os)).unwrap();
        let mut out = Vec::new();
        injector.look(beginning(), &mut out).unwrap();
        assert_eq!(injector.awaits(), Awaits::ItsStep);
        injector.end(&mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "fault 1a, kill-session-job: never injected, as the run never saw the target live while unit 1 has its session step open with both faults of its pair ready to strike\n\
             fault 1b, mark: never injected, as the run never saw that unit 1 has its session step open with both faults of its pair ready to strike\n"
        );
    }

    #[test]
    fn a_pair_strikes_with_neither_fault_while_the_one_on_disk_finds_nothing_to_strike() {
        let on_disk = crate::fault::named("tree-deleted").unwrap();
        for seed in 0..10 {
            let plan = pairs_of(seed, 1, &[on_disk, LEAVES_A_MARK], &[1]);
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let store = store_with_two_open_sessions(root);
            let os = os::Scripted::new();
            let run = run_in(root);
            let mut injector =
                Injector::new(&plan, &run, function_of, store, &wall, no_kills(&os)).unwrap();
            let mut out = Vec::new();
            injector.look(beginning(), &mut out).unwrap();
            assert_eq!(injector.awaits(), Awaits::ItsStep, "{plan}");
            assert!(!root.join("one").exists(), "{plan}");
            begins_a_repo_in(&tree_of_unit_1(root));
            injector.look(beginning(), &mut out).unwrap();
            assert_eq!(injector.awaits(), Awaits::Undo, "{plan}");
            assert!(root.join("one").exists(), "{plan}");
            assert!(!tree_of_unit_1(root).exists(), "{plan}");
        }
    }

    #[test]
    fn a_timeline_whose_second_fault_comes_after_the_undo_of_the_first_has_no_such_moment() {
        let at = |second| wall() + SignedDuration::from_secs(second);
        let timeline = |second| Timeline {
            pairs: vec![[(0, 2), (second, second + 2)].map(|(from, to)| {
                Some(Stood {
                    injected: at(from),
                    undone: Some(at(to)),
                })
            })],
            said: String::new(),
        };
        assert!(timeline(1).has_a_moment_with_both_active_in_each_pair());
        assert!(!timeline(2).has_a_moment_with_both_active_in_each_pair());
        assert!(!timeline(3).has_a_moment_with_both_active_in_each_pair());
    }

    #[test]
    fn a_second_fault_whose_step_opens_only_after_the_first_is_over_is_never_injected() {
        for (first, over) in [(LEAVES_A_MARK, 2000), (KILLS, 5000)] {
            let on = |unit, fault| Planned {
                fault,
                trigger: StepOpen {
                    unit,
                    step: "session",
                },
            };
            let mut plan = pairs_of(1, 1, &[LEAVES_A_MARK, KILLS], &[1]);
            plan.entries[0] = Entry {
                first: on(1, first),
                second: Some(on(3, LEAVES_ANOTHER_MARK)),
            };
            let opens_at = |opens| {
                Timeline::laid_out(&plan, move |now, store| {
                    if now == opens {
                        store
                            .execute_batch(
                                "INSERT INTO unit (id, title, state, attempt, holder, lease_until, created_at)
                                 VALUES (3, 'Three', 'claimed', 1, 'lane-3', 9000, 1);
                                 INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                                 VALUES (3, 1, 0, 'session', '{}', 1);",
                            )
                            .unwrap();
                    }
                })
            };
            let in_time = opens_at(over - 250);
            assert!(
                in_time.has_a_moment_with_both_active_in_each_pair(),
                "{}",
                in_time.said
            );
            let late = opens_at(over);
            assert!(late.pairs[0][1].is_none(), "{}", late.said);
            assert!(
                late.said.contains("fault 1b, another mark: never injected, as the run never saw that unit 3 has its session step open before fault 1a was over"),
                "{}",
                late.said
            );
        }
    }

    #[test]
    fn the_rig_looks_for_the_second_step_often_and_asks_nothing_of_the_store_while_the_first_stands()
     {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut plan = pairs_of(1, 1, &[LEAVES_A_MARK, LEAVES_ANOTHER_MARK], &[1]);
        plan.entries[0].first.fault = LEAVES_A_MARK;
        plan.entries[0].second.as_mut().unwrap().trigger.unit = 3;
        let store = store_with_two_open_sessions(root);
        let os = os::Scripted::new();
        let run = run_in(root);
        let mut injector =
            Injector::new(&plan, &run, function_of, store, &wall, no_kills(&os)).unwrap();
        let start = beginning();
        assert_eq!(injector.awaits(), Awaits::ItsStep);
        injector.look(start, &mut Vec::new()).unwrap();
        assert_eq!(injector.awaits(), Awaits::ItsStepBeforeAnUndo);
        assert!(root.join("looks").exists(), "workers still wait to be seen");
        injector
            .look(start + Duration::from_secs(2), &mut Vec::new())
            .unwrap();
        assert_eq!(injector.awaits(), Awaits::Nothing);
        assert!(!root.join("looks").exists());
    }

    #[test]
    fn a_fault_that_stands_awaits_its_undo_so_the_rig_asks_nothing_of_the_store_until_then() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let plan = Plan::draw(1, &[LEAVES_A_MARK], &[1]).unwrap();
        let store = store_with_two_open_sessions(root);
        let os = os::Scripted::new();
        let run = run_in(root);
        let mut injector =
            Injector::new(&plan, &run, function_of, store, &wall, no_kills(&os)).unwrap();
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
        let mut injector =
            Injector::new(&plan, &run, function_of, store, &wall, no_kills(&os)).unwrap();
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
        let mut injector =
            Injector::new(&plan, &run, function_of, store, &wall, no_kills(&os)).unwrap();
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
