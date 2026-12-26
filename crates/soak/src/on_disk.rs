use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

use crate::fault::{Injection, Struck};
use crate::rig::said_by;

pub const LOCKS_THE_INDEX_IN: &str = "session";
pub const LOCKS_THE_BRANCH_IN: &str = "check";

const NO_TREE: &str = "the unit's work tree already gone";
const NO_ROOM_FOR_A_LOCK: &str = "a lock already there";

pub fn finds_no_tree(struck: &Struck<'_>) -> anyhow::Result<Option<&'static str>> {
    Ok((!is_a_work_tree(&struck.tree()?)?).then_some(NO_TREE))
}

pub fn delete_the_tree(struck: &mut Struck<'_>) -> anyhow::Result<Injection> {
    if let Some(found) = finds_no_tree(struck)? {
        return Ok(Injection::NotYet { found });
    }
    let tree = struck.tree()?;
    match std::fs::remove_dir_all(&tree) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            Ok(Injection::NotYet { found: NO_TREE })
        }
        deleted => {
            deleted.with_context(|| format!("cannot delete {}", tree.display()))?;
            Ok(Injection::Done)
        }
    }
}

pub fn finds_no_room_for_a_lock(struck: &Struck<'_>) -> anyhow::Result<Option<&'static str>> {
    Ok(match lock_to_leave(struck)? {
        None => Some(NO_TREE),
        Some(lock) => lock.try_exists()?.then_some(NO_ROOM_FOR_A_LOCK),
    })
}

pub fn leave_a_lock(struck: &mut Struck<'_>) -> anyhow::Result<Injection> {
    let Some(lock) = lock_to_leave(struck)? else {
        return Ok(Injection::NotYet { found: NO_TREE });
    };
    if let Some(dir) = lock.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match std::fs::File::create_new(&lock) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(Injection::NotYet {
            found: NO_ROOM_FOR_A_LOCK,
        }),
        left => {
            left.with_context(|| format!("cannot leave the lock {}", lock.display()))?;
            Ok(Injection::Done)
        }
    }
}

fn lock_to_leave(struck: &Struck<'_>) -> anyhow::Result<Option<PathBuf>> {
    match struck.trigger.step {
        LOCKS_THE_INDEX_IN => {
            let tree = struck.tree()?;
            if !is_a_work_tree(&tree)? {
                return Ok(None);
            }
            match git_path(&tree, "index.lock") {
                Err(_) if !is_a_work_tree(&tree)? => Ok(None),
                lock => lock.map(Some),
            }
        }
        LOCKS_THE_BRANCH_IN => {
            let branch = tracker::branch_of(&struck.connect()?, struck.unit())?;
            git_path(&struck.run.repo, &format!("refs/heads/{branch}.lock")).map(Some)
        }
        step => bail!("no lock is chosen for the step {step}: name one in lock_to_leave"),
    }
}

fn is_a_work_tree(dir: &Path) -> std::io::Result<bool> {
    os::try_has_checkout(dir)
}

fn git_path(dir: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let said = said_by(Command::new("git").arg("-C").arg(dir).args([
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        name,
    ]))?;
    Ok(PathBuf::from(String::from_utf8(said)?.trim_end()))
}

#[cfg(test)]
mod tests {
    use std::process::Output;

    use jiff::Timestamp;
    use store::Store;
    use tracker::{Tracker, UnitId};

    use super::*;
    use crate::fault::{Fault, Inject, Run, named};
    use crate::injector::{Awaits, Injector};
    use crate::kill::Kills;
    use crate::plan::{Entry, Plan, Planned, StepOpen};

    const UNIT: UnitId = UnitId(1);
    const ATTEMPT: u32 = 2;

    struct Fixture {
        dir: tempfile::TempDir,
        branch: String,
    }

    impl Fixture {
        fn with_open(step: &str) -> Fixture {
            let dir = tempfile::tempdir().unwrap();
            let mut store =
                Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
            Tracker::new(&mut store)
                .add("Write a", "", "unit", Timestamp::UNIX_EPOCH)
                .unwrap();
            let sql = store.sql().unwrap();
            sql.execute(
                "UPDATE unit SET state = 'claimed', attempt = ?1, holder = 'lane-1', lease_until = 9000",
                [ATTEMPT],
            )
            .unwrap();
            sql.execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (1, 1, 1, ?2, '{}', 1), (1, ?1, 1, ?2, '{}', 2)",
                rusqlite::params![ATTEMPT, step],
            )
            .unwrap();
            let branch = tracker::branch_of(sql, UNIT).unwrap();
            let fixture = Fixture { dir, branch };
            std::fs::create_dir(fixture.repo()).unwrap();
            git(&fixture.repo(), &["init", "-q", "-b", "main"]);
            git(
                &fixture.repo(),
                &["commit", "-q", "--allow-empty", "-m", "begin"],
            );
            fixture.add_tree(1, &["--detach"]);
            fixture.add_tree(ATTEMPT, &["-b", &fixture.branch]);
            std::fs::write(fixture.tree(ATTEMPT).join("half.txt"), "half").unwrap();
            fixture
        }

        fn add_tree(&self, attempt: u32, how: &[&str]) {
            let tree = self.tree(attempt);
            let add = ["worktree", "add", "-q", tree.to_str().unwrap()];
            git(&self.repo(), &[&add[..], how].concat());
        }

        fn repo(&self) -> PathBuf {
            self.dir.path().join("repo")
        }

        fn tree(&self, attempt: u32) -> PathBuf {
            lane::work_tree(self.dir.path(), UNIT, attempt)
        }

        fn injecting<T>(&self, faults: &[Fault], then: impl FnOnce(&mut Injector<'_>) -> T) -> T {
            let run = Run {
                root: self.dir.path(),
                repo: self.repo(),
                database: self.dir.path().join("state.db"),
                up: &|| panic!("a fault on disk runs no up"),
            };
            let mut plan = Plan::draw(1, &[], &[]).unwrap();
            plan.entries = faults
                .iter()
                .map(|fault| Entry {
                    first: Planned {
                        fault: *fault,
                        trigger: StepOpen {
                            unit: UNIT.0,
                            step: fault.while_open[0],
                        },
                    },
                    second: None,
                })
                .collect();
            let os = test_services::Scripted::new();
            let kills = Kills {
                jobs: "wf-00000001-",
                os: &os,
                run: &|_| panic!("a fault on disk kills no service"),
            };
            let store = Store::open_to_read(&run.database).unwrap();
            let remote = tempfile::tempdir().unwrap();
            let mut injector = Injector::new(
                &plan,
                &run,
                crate::injector::tests::remote(remote.path()),
                |_| Some("a"),
                store.read_only().unwrap(),
                &|| Timestamp::UNIX_EPOCH,
                kills,
            )
            .unwrap();
            then(&mut injector)
        }

        fn strike(&self, fault: Fault) {
            self.injecting(&[fault], |injector| {
                injector.look(beginning(), &mut Vec::new()).unwrap();
                assert_eq!(injector.awaits(), Awaits::Nothing, "nothing undoes it");
            });
        }

        fn begin_attempt(&self, attempt: u32, step: &str) {
            self.add_tree(attempt, &["--detach"]);
            let store =
                Store::open(&self.dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
            let sql = store.sql().unwrap();
            sql.execute("UPDATE unit SET attempt = ?1", [attempt])
                .unwrap();
            sql.execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (1, ?1, 1, ?2, '{}', 3)",
                rusqlite::params![attempt, step],
            )
            .unwrap();
        }

        fn index_lock(&self, attempt: u32) -> PathBuf {
            git_path(&self.tree(attempt), "index.lock").unwrap()
        }

        fn looks_counted(&self) -> String {
            std::fs::read_to_string(self.dir.path().join("looks")).unwrap()
        }

        fn commit(&self) -> Output {
            ran(
                &self.tree(ATTEMPT),
                &["commit", "-q", "--allow-empty", "-m", "more"],
            )
        }

        fn loses_only_its_directory_to(&self, fault: Fault) -> Result<(), String> {
            let head = git(&self.repo(), &["rev-parse", &self.branch]);
            self.strike(fault);
            assert!(!self.tree(ATTEMPT).exists());
            assert!(self.tree(1).join(".git").exists(), "that is another tree");
            assert_eq!(git(&self.repo(), &["rev-parse", &self.branch]), head);
            let pruned = ran(&self.repo(), &["worktree", "prune", "--verbose"]);
            let pruned = String::from_utf8(pruned.stderr).unwrap();
            if pruned.contains(&format!("Removing worktrees/unit-1-a{ATTEMPT}:")) {
                Ok(())
            } else {
                Err(format!("no stale registration to prune: {pruned:?}"))
            }
        }
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "an Instant has no other beginning, and these faults have no length to measure"
    )]
    fn beginning() -> std::time::Instant {
        std::time::Instant::now()
    }

    fn ran(dir: &Path, args: &[&str]) -> Output {
        Command::new("git")
            .args(["-c", "user.name=soak", "-c", "user.email=soak@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .env("LC_ALL", "C")
            .output()
            .unwrap()
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let ran = ran(dir, args);
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn a_deleted_tree_leaves_the_branch_and_a_registration_for_prune_to_clear() {
        let fixture = Fixture::with_open("session");
        fixture
            .loses_only_its_directory_to(named("tree-deleted").unwrap())
            .unwrap();
    }

    #[test]
    fn a_fault_that_has_git_remove_the_tree_leaves_no_stale_registration() {
        let fixture = Fixture::with_open("session");
        let tidy = Fault {
            inject: Inject::Do(|struck| {
                let tree = struck.tree()?;
                said_by(
                    Command::new("git")
                        .arg("-C")
                        .arg(&struck.run.repo)
                        .args(["worktree", "remove", "--force"])
                        .arg(tree),
                )?;
                Ok(Injection::Done)
            }),
            ..named("tree-deleted").unwrap()
        };
        let refused = fixture.loses_only_its_directory_to(tidy).unwrap_err();
        assert!(refused.contains("no stale registration"), "{refused}");
    }

    #[test]
    fn a_lock_left_at_either_step_fails_a_commit_in_the_tree_as_held_by_another_git() {
        let fault = named("lock-left").unwrap();
        for step in fault.while_open {
            let fixture = Fixture::with_open(step);
            assert!(fixture.commit().status.success());
            fixture.strike(during(step, fault.name));
            let refused = fixture.commit();
            assert!(!refused.status.success(), "{step}");
            let said = String::from_utf8(refused.stderr).unwrap();
            assert!(lane::held_by_another_git(&said), "{step}: {said}");
            let lock = match *step {
                LOCKS_THE_INDEX_IN => String::from("worktrees/unit-1-a2/index.lock"),
                _ => format!("refs/heads/{}.lock", fixture.branch),
            };
            assert!(said.contains(&lock), "{step}: {said}");
        }
    }

    fn during(step: &'static str, name: &str) -> Fault {
        let fault = named(name).unwrap();
        let at = fault.while_open.iter().position(|open| *open == step);
        Fault {
            while_open: std::slice::from_ref(&fault.while_open[at.unwrap()]),
            ..fault
        }
    }

    #[test]
    fn a_second_fault_on_an_attempt_the_first_left_nothing_to_strike_in_waits_for_the_next_attempt()
    {
        for (first, second) in [
            ("tree-deleted", "tree-deleted"),
            ("tree-deleted", "lock-left"),
            ("lock-left", "lock-left"),
        ] {
            let fixture = Fixture::with_open("session");
            let faults = [first, second].map(|name| during("session", name));
            let mut out = Vec::new();
            fixture.injecting(&faults, |injector| {
                for looks in ["0", "1", "2"] {
                    injector.look(beginning(), &mut out).unwrap();
                    assert_eq!(injector.awaits(), Awaits::ItsStep, "{first}, {second}");
                    assert_eq!(fixture.looks_counted(), looks, "the worker waits on these");
                }
                fixture.begin_attempt(3, "session");
                injector.look(beginning(), &mut out).unwrap();
                assert_eq!(injector.awaits(), Awaits::Nothing, "{first}, {second}");
            });
            match second {
                "tree-deleted" => assert!(!fixture.tree(3).exists()),
                _ => assert!(fixture.index_lock(3).exists()),
            }
            assert_eq!(
                String::from_utf8(out).unwrap(),
                format!(
                    "fault 1, {first}: injected, with nothing to undo\nfault 2, {second}: injected, with nothing to undo\n"
                )
            );
        }
    }

    #[test]
    fn a_second_lock_on_a_branch_waits_until_the_first_is_removed() {
        let fixture = Fixture::with_open("check");
        let lock = fixture
            .repo()
            .join(format!(".git/refs/heads/{}.lock", fixture.branch));
        fixture.injecting(&[during("check", "lock-left"); 2], |injector| {
            let mut look = || {
                injector.look(beginning(), &mut Vec::new()).unwrap();
                injector.awaits()
            };
            assert_eq!(look(), Awaits::ItsStep);
            assert_eq!(look(), Awaits::ItsStep);
            std::fs::remove_file(&lock).unwrap();
            assert_eq!(look(), Awaits::Nothing);
        });
        assert!(lock.exists());
    }

    #[test]
    fn a_lock_a_running_git_holds_is_never_written_over_and_the_run_goes_on_to_say_so() {
        let fixture = Fixture::with_open("session");
        let held = fixture.index_lock(ATTEMPT);
        std::fs::write(&held, "half an index").unwrap();
        let mut out = Vec::new();
        fixture.injecting(&[during("session", "lock-left")], |injector| {
            injector.look(beginning(), &mut out).unwrap();
            assert_eq!(injector.awaits(), Awaits::ItsStep);
            injector.end(&mut out).unwrap();
        });
        assert_eq!(std::fs::read_to_string(&held).unwrap(), "half an index");
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "fault 1, lock-left: never injected, as the run found a lock already there while unit 1 has its session step open\n"
        );
    }

    #[test]
    fn an_empty_git_folder_is_no_work_tree_to_strike() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        assert!(!is_a_work_tree(dir.path()).unwrap());
    }

    #[test]
    fn a_tree_that_stands_but_git_cannot_read_is_an_error_and_not_a_wait() {
        let fixture = Fixture::with_open("session");
        std::fs::write(fixture.tree(ATTEMPT).join(".git"), "no git directory").unwrap();
        let refused = fixture.injecting(&[during("session", "lock-left")], |injector| {
            injector.look(beginning(), &mut Vec::new()).unwrap_err()
        });
        let refused = format!("{refused:#}");
        assert!(refused.contains("invalid gitfile format"), "{refused}");
    }
}
