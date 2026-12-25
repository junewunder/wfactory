use std::process::Command;

use anyhow::{bail, ensure};
use lane::{LANDER_SEAT, MemberTag, StepTag};
use os::{JobName, Observed, Os};
use rusqlite::Connection;

use crate::plan::{Effect, StepOpen};

#[derive(Debug, Clone, Copy)]
pub enum Target {
    Keeper,
    Lane,
    Lander,
    SessionJob,
    CheckJob,
    LaneWithJob,
}

pub fn keeper(jobs: &str) -> anyhow::Result<JobName> {
    Ok(JobName::new(
        jobs.replacen("wf-", "wf-keeper-", 1).trim_end_matches('-'),
    )?)
}

pub struct Kills<'a> {
    pub jobs: &'a str,
    pub os: &'a dyn Os,
    pub run: &'a dyn Fn(&mut Command) -> anyhow::Result<()>,
}

#[derive(Debug, PartialEq, Eq)]
struct Pick {
    step: Effect,
    services: Vec<JobName>,
}

impl Kills<'_> {
    fn pick(
        &self,
        store: &mut Connection,
        trigger: StepOpen,
        target: Target,
    ) -> anyhow::Result<Option<Pick>> {
        let snapshot = store.transaction()?;
        let Some(step) = trigger.find(&snapshot)? else {
            return Ok(None);
        };
        if step.submitted && matches!(target, Target::SessionJob | Target::LaneWithJob) {
            return Ok(None);
        }
        let Some(run) = tracker::open_run_in(&snapshot)? else {
            return Ok(None);
        };
        if matches!(target, Target::Keeper) {
            return Ok(Some(Pick {
                step,
                services: vec![keeper(self.jobs)?],
            }));
        }

        let seat = match target {
            Target::Lane | Target::LaneWithJob => {
                step.holder.as_deref().and_then(tracker::lane_of_holder)
            }
            Target::Lander if step.holder.is_none() => Some(LANDER_SEAT),
            _ => None,
        };
        let mut member = None;
        let mut job = None;
        let mut statement = snapshot.prepare(
            "SELECT id, name, tag FROM job WHERE ended_at IS NULL AND state IN ('launching', 'running')
             AND tag IS NOT NULL ORDER BY id",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let tag: String = row.get(2)?;
            let is_member = MemberTag::parse(&tag)
                .is_some_and(|tag| tag.run == run.id && Some(tag.seat) == seat);
            if !is_member && StepTag::parse(&tag) != Some(step.tag) {
                continue;
            }
            let id: i64 = row.get(0)?;
            let name: String = row.get(1)?;
            ensure!(
                name == format!("{}{id}", self.jobs),
                "refusing to kill {name:?}, expected the toy's job {}{id}",
                self.jobs
            );
            if is_member {
                member = Some(JobName::new(name)?);
            } else {
                job = Some(JobName::new(name)?);
            }
        }
        let services = match (target, member, job) {
            (Target::Lane | Target::Lander, Some(member), _) => vec![member],
            (Target::SessionJob | Target::CheckJob, _, Some(job)) => vec![job],
            (Target::LaneWithJob, Some(lane), Some(job)) => vec![lane, job],
            _ => return Ok(None),
        };
        Ok(Some(Pick { step, services }))
    }

    pub fn ready(
        &self,
        store: &mut Connection,
        trigger: StepOpen,
        target: Target,
    ) -> anyhow::Result<Option<Command>> {
        let Some(pick) = self.pick(store, trigger, target)? else {
            return Ok(None);
        };
        for service in &pick.services {
            match self.os.observe(service) {
                Observed::Running { .. } => {}
                Observed::Unknown { why } => {
                    bail!("cannot tell whether {service} is running: {why}")
                }
                _ => return Ok(None),
            }
        }
        if self.pick(store, trigger, target)?.as_ref() != Some(&pick) {
            return Ok(None);
        }
        let mut command = Command::new("systemctl");
        command
            .args(["--user", "kill", "--signal=KILL"])
            .args(pick.services.iter().map(JobName::systemd_unit));
        Ok(Some(command))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::time::Instant;

    use jiff::Timestamp;
    use store::Store;
    use test_services::Scripted;

    use super::*;
    use crate::fault::{Inject, Run, named};
    use crate::injector::{Awaits, Injector};
    use crate::plan::Plan;

    struct Fixture {
        dir: tempfile::TempDir,
        store: Store,
        os: Scripted,
    }

    impl Fixture {
        fn new() -> Fixture {
            let dir = tempfile::tempdir().unwrap();
            let store =
                Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
            store.sql().unwrap().execute_batch(
                "INSERT INTO run (id, started_at, upped_at, lanes, grace_ms, ended_at)
                 VALUES (1, 1, 1, 2, 0, 2), (2, 3, 3, 2, 0, NULL);
                 INSERT INTO unit (id, title, state, attempt, holder, lease_until, created_at)
                 VALUES (1, 'One', 'claimed', 1, 'lane-2', 9000, 1), (2, 'Two', 'claimed', 3, 'lane-1', 9000, 1);
                 INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (1, 1, 0, 'rebase', '{}', 1), (2, 2, 4, 'rebase', '{}', 1);
                 INSERT INTO job (id, name, tag, state, spec, launched_at)
                 VALUES (1, 'wf-00000001-1', 'run2.m1.n1', 'exited', '{}', 1),
                        (2, 'wf-00000001-2', 'run2.m0.n1', 'running', '{}', 1),
                        (3, 'wf-00000001-3', 'run2.m1.n2', 'launching', '{}', 2),
                        (4, 'wf-00000001-4', 'run2.m2.n1', 'running', '{}', 1),
                        (5, 'wf-00000001-5', 't2.a3.s4', 'running', '{}', 3),
                        (6, 'wf-00000001-6', 't2.a3.s3', 'running', '{}', 1),
                        (7, 'wf-00000001-7', 't2.a2.s4', 'running', '{}', 1),
                        (8, 'wf-00000001-8', 'run1.m1.n1', 'running', '{}', 1);"
            ).unwrap();
            let os = Scripted::new();
            let live = Observed::Running {
                pid: 123,
                memory_in_use: None,
            };
            os.set(&JobName::new("wf-keeper-00000001").unwrap(), live.clone());
            for id in 1..=8 {
                os.set(
                    &JobName::new(format!("wf-00000001-{id}")).unwrap(),
                    live.clone(),
                );
            }
            Fixture { dir, store, os }
        }

        fn open(&self, kind: &str) {
            self.store
                .sql()
                .unwrap()
                .execute(
                    "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (2, 3, 4, ?1, '{}', 3)",
                    [kind],
                )
                .unwrap();
        }

        fn command(&self, name: &str) -> anyhow::Result<Option<Vec<String>>> {
            let fault = named(name).unwrap();
            let Inject::Kill(target) = fault.inject else {
                panic!("expected a kill")
            };
            let trigger = StepOpen {
                unit: 2,
                step: fault.while_open[0],
            };
            let kills = Kills {
                jobs: "wf-00000001-",
                os: &self.os,
                run: &|_| panic!("only choosing"),
            };
            Ok(kills
                .ready(&mut self.store.read_only()?, trigger, target)?
                .as_ref()
                .map(words))
        }
    }

    fn words(command: &Command) -> Vec<String> {
        std::iter::once(command.get_program())
            .chain(command.get_args())
            .map(|word| word.to_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "the clock stands still through all three snapshots"
    )]
    fn the_lane_is_killed_only_in_the_snapshot_with_its_units_rebase_open() {
        let fixture = Fixture::new();
        let commands = RefCell::new(Vec::new());
        let plan = Plan::draw(7, &[named("kill-lane@rebase").unwrap()], &[2]).unwrap();
        let kills = Kills {
            jobs: "wf-00000001-",
            os: &fixture.os,
            run: &|command| {
                commands.borrow_mut().push(words(command));
                Ok(())
            },
        };
        let run = Run {
            root: fixture.dir.path(),
            repo: fixture.dir.path().join("repo"),
            database: fixture.dir.path().join("state.db"),
            up: &|| panic!("a kill runs no up"),
        };
        let mut injector = Injector::new(
            &plan,
            &run,
            crate::injector::tests::remote(fixture.dir.path()),
            |_| Some("two"),
            fixture.store.read_only().unwrap(),
            &|| Timestamp::UNIX_EPOCH,
            kills,
        )
        .unwrap();
        let now = Instant::now();
        let mut out = Vec::new();
        injector.look(now, &mut out).unwrap();
        assert_eq!(injector.awaits(), Awaits::ItsStep);
        assert!(
            commands.borrow().is_empty(),
            "ignore another unit and an older attempt"
        );
        fixture.open("rebase");
        injector.look(now, &mut out).unwrap();
        assert_eq!(injector.awaits(), Awaits::Nothing);
        assert_eq!(
            commands.borrow().as_slice(),
            [[
                "systemctl",
                "--user",
                "kill",
                "--signal=KILL",
                "wf-00000001-3.service"
            ]],
            "kill the service of the lane holding unit 2 while its rebase is open"
        );
        fixture
            .store
            .sql()
            .unwrap()
            .execute(
                "UPDATE effect SET ended_at = 4, result = '{}' WHERE unit = 2 AND attempt = 3",
                [],
            )
            .unwrap();
        assert!(
            fixture.command("kill-lane@rebase").unwrap().is_none(),
            "an ended step must select no service"
        );
        injector.look(now, &mut out).unwrap();
        injector.end(&mut out).unwrap();
        assert_eq!(commands.borrow().len(), 1);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "fault 1, kill-lane: injected, with nothing to undo\n"
        );
    }

    #[test]
    fn a_job_goes_with_its_own_step_and_the_pair_takes_both_services_in_one_kill() {
        for kind in ["session", "check"] {
            let fixture = Fixture::new();
            fixture.open(kind);
            let job = format!("kill-{kind}-job@{kind}");
            let both = format!("kill-lane-with-job@{kind}");
            assert_eq!(
                fixture.command(&job).unwrap().unwrap()[4..],
                ["wf-00000001-5.service"]
            );
            assert_eq!(
                fixture.command(&both).unwrap().unwrap(),
                [
                    "systemctl",
                    "--user",
                    "kill",
                    "--signal=KILL",
                    "wf-00000001-3.service",
                    "wf-00000001-5.service"
                ]
            );
            fixture
                .store
                .sql()
                .unwrap()
                .execute(
                    "UPDATE job SET state = 'exited', ended_at = 4 WHERE id = 5",
                    [],
                )
                .unwrap();
            assert!(fixture.command(&job).unwrap().is_none());
            assert!(
                fixture.command(&both).unwrap().is_none(),
                "never kill just the lane of a pair"
            );
        }
    }

    #[test]
    fn only_a_session_that_has_not_submitted_can_be_lost_to_a_kill() {
        let fixture = Fixture::new();
        fixture.open("session");
        fixture
            .store
            .sql()
            .unwrap()
            .execute_batch(
                "INSERT INTO submission (effect, outcome, report, at)
             SELECT id, 'done', 'wrote the function', 4 FROM effect WHERE kind = 'session';",
            )
            .unwrap();
        for name in ["kill-session-job@session", "kill-lane-with-job@session"] {
            assert!(
                fixture.command(name).unwrap().is_none(),
                "skip {name} after submission"
            );
        }
    }

    #[test]
    fn the_keeper_belongs_to_the_store_and_the_lander_to_the_open_run() {
        let fixture = Fixture::new();
        fixture.open("rebase");
        assert_eq!(
            fixture.command("kill-keeper@rebase").unwrap().unwrap()[4..],
            ["wf-keeper-00000001.service"]
        );
        fixture.store.sql().unwrap().execute_batch(
            "INSERT INTO candidate (id, unit, attempt, commit_sha, base, handed_at, checked, checks)
             VALUES (1, 2, 3, 'head', 'base', 2, '{}', '[]');
             UPDATE unit SET state = 'landing', candidate = 1, holder = NULL, lease_until = NULL WHERE id = 2;"
        ).unwrap();
        assert_eq!(
            fixture.command("kill-lander@rebase").unwrap().unwrap()[4..],
            ["wf-00000001-2.service"]
        );
        assert!(fixture.command("kill-lane@rebase").unwrap().is_none());
        fixture
            .store
            .sql()
            .unwrap()
            .execute("UPDATE run SET ended_at = 5 WHERE id = 2", [])
            .unwrap();
        assert!(fixture.command("kill-lander@rebase").unwrap().is_none());
    }

    #[test]
    fn a_service_with_no_process_or_outside_the_toy_is_never_signalled() {
        let fixture = Fixture::new();
        fixture.open("session");
        fixture
            .os
            .set(&JobName::new("wf-00000001-5").unwrap(), Observed::Starting);
        assert!(
            fixture
                .command("kill-lane-with-job@session")
                .unwrap()
                .is_none()
        );
        fixture
            .store
            .sql()
            .unwrap()
            .execute("UPDATE job SET name = 'unrelated' WHERE id = 5", [])
            .unwrap();
        let refused = fixture
            .command("kill-session-job@session")
            .unwrap_err()
            .to_string();
        assert!(refused.contains("unrelated"), "{refused}");
    }
}
