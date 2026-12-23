use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

use crate::fault::Struck;
use crate::rig::said_by;

pub const LOCKS_THE_INDEX_IN: &str = "session";
pub const LOCKS_THE_BRANCH_IN: &str = "check";

pub fn delete_the_tree(struck: &mut Struck<'_>) -> anyhow::Result<()> {
    let tree = struck.tree()?;
    std::fs::remove_dir_all(&tree).with_context(|| format!("cannot delete {}", tree.display()))
}

pub fn leave_a_lock(struck: &mut Struck<'_>) -> anyhow::Result<()> {
    let lock = match struck.trigger.step {
        LOCKS_THE_INDEX_IN => git_path(&struck.tree()?, "index.lock")?,
        LOCKS_THE_BRANCH_IN => {
            let branch = tracker::branch_of(&struck.connect()?, struck.unit())?;
            git_path(&struck.run.repo, &format!("refs/heads/{branch}.lock"))?
        }
        step => bail!("no lock is chosen for the step {step}: name one in leave_a_lock"),
    };
    if let Some(dir) = lock.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::File::create_new(&lock)
        .with_context(|| format!("cannot leave the lock {}", lock.display()))?;
    Ok(())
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
    use crate::plan::Plan;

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

        fn strike(&self, fault: Fault) {
            let run = Run {
                root: self.dir.path(),
                repo: self.repo(),
                database: self.dir.path().join("state.db"),
                up: &|| panic!("a fault on disk runs no up"),
            };
            let plan = Plan::draw(1, &[fault], &[UNIT.0]).unwrap();
            let os = os::Scripted::new();
            let kills = Kills {
                jobs: "wf-00000001-",
                os: &os,
                run: &|_| panic!("a fault on disk kills no service"),
            };
            let store = Store::open_to_read(&run.database).unwrap();
            let mut injector = Injector::new(
                &plan,
                &run,
                |_| Some("a"),
                store.read_only().unwrap(),
                &|| Timestamp::UNIX_EPOCH,
                kills,
            )
            .unwrap();
            injector.look(beginning(), &mut Vec::new()).unwrap();
            assert_eq!(injector.awaits(), Awaits::Nothing, "nothing undoes it");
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
                )
                .map(drop)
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
            fixture.strike(Fault {
                while_open: std::slice::from_ref(step),
                ..fault
            });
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

    #[test]
    fn a_lock_a_running_git_holds_is_never_written_over() {
        let fixture = Fixture::with_open("session");
        let held = git_path(&fixture.tree(ATTEMPT), "index.lock").unwrap();
        std::fs::write(&held, "half an index").unwrap();
        let run = Run {
            root: fixture.dir.path(),
            repo: fixture.repo(),
            database: fixture.dir.path().join("state.db"),
            up: &|| Ok(()),
        };
        let mut struck = Struck {
            run: &run,
            function: "a",
            trigger: crate::plan::StepOpen {
                unit: UNIT.0,
                step: "session",
            },
            attempt: Some(ATTEMPT),
            lock: None,
        };
        let refused = leave_a_lock(&mut struck).unwrap_err().to_string();
        assert!(refused.contains("cannot leave the lock"), "{refused}");
        assert_eq!(std::fs::read_to_string(&held).unwrap(), "half an index");
    }
}
