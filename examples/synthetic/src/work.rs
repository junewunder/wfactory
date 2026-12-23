use std::path::Path;

use synthetic::{Change, Kind, Meeting, Script};

use crate::git;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Worked {
    Done(String),
    Cant(String),
}

pub fn work(script: &Script, change: &Change, tree: &Path) -> anyhow::Result<Worked> {
    let edited = if merge_under_way(tree)? {
        match &change.kind {
            Kind::SameFile {
                with,
                meeting: Meeting::Conflicts,
            } => script.settle(tree, &change.id, with),
            _ => {
                return Ok(Worked::Cant(format!(
                    "the script settles no conflict of {} ({})",
                    change.title, change.id
                )));
            }
        }
    } else if !change.is_held_by(tree)? {
        change.apply(tree)
    } else if let Kind::Breaks { .. } = change.kind {
        script.repair(tree, &change.id)
    } else {
        return Ok(Worked::Cant(format!(
            "the tree already holds {} ({}), and the script has no fix for it",
            change.title, change.id
        )));
    };
    Ok(match edited {
        Ok(()) => Worked::Done(format!("{} ({})", change.title, change.id)),
        Err(error) => Worked::Cant(error.to_string()),
    })
}

fn merge_under_way(tree: &Path) -> anyhow::Result<bool> {
    let asked = ["rev-parse", "--quiet", "--verify", "MERGE_HEAD"];
    Ok(git::ran(tree, &asked)?.status.success())
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use synthetic::{BRANCH, CHECK, Plan, Repository};

    use super::*;

    const WHO: [&str; 4] = ["-c", "user.name=test", "-c", "user.email=test@localhost"];

    struct World {
        script: Script,
        repository: Repository,
        _dir: tempfile::TempDir,
    }

    impl World {
        fn of(plan: Plan) -> World {
            let dir = tempfile::tempdir().unwrap();
            let script = Script::generate(&Plan { seed: 584, ..plan });
            let repository = script.create_repository_in(dir.path()).unwrap();
            World {
                script,
                repository,
                _dir: dir,
            }
        }

        fn tree(&self) -> &Path {
            &self.repository.clone
        }

        fn git(&self, args: &[&str]) {
            git::said(self.tree(), &[&WHO, args].concat()).unwrap();
        }

        fn works(&self, nth: usize) -> Worked {
            work(&self.script, &self.script.changes()[nth], self.tree()).unwrap()
        }

        fn commits_the_work_of(&self, nth: usize) {
            let change = &self.script.changes()[nth];
            assert_eq!(
                self.works(nth),
                Worked::Done(format!("{} ({})", change.title, change.id))
            );
            self.git(&["add", "--all"]);
            self.git(&["commit", "-q", "-m", "work"]);
        }

        fn first_is_on_the_default_branch_and_second_on_its_own(&self) {
            self.git(&["switch", "-q", "-c", "second"]);
            self.commits_the_work_of(1);
            self.git(&["switch", "-q", BRANCH]);
            self.commits_the_work_of(0);
            self.git(&["switch", "-q", "second"]);
        }

        fn passes(&self) -> bool {
            Command::new(CHECK[0])
                .args(&CHECK[1..])
                .current_dir(self.tree())
                .output()
                .unwrap()
                .status
                .success()
        }
    }

    #[test]
    fn a_conflict_of_two_changes_is_settled_with_both() {
        let world = World::of(Plan {
            conflicting_pairs: 1,
            ..Plan::default()
        });
        world.first_is_on_the_default_branch_and_second_on_its_own();
        let merge = [&WHO[..], &["merge", "-q", "--no-edit", BRANCH]].concat();
        let merged = git::ran(world.tree(), &merge).unwrap();
        assert!(!merged.status.success(), "{merged:?}");
        world.commits_the_work_of(1);
        assert!(world.passes());
        for change in world.script.changes() {
            assert!(change.is_held_by(world.tree()).unwrap(), "{change:?}");
        }
    }

    #[test]
    fn a_change_that_another_breaks_is_repaired_once_both_are_in_the_tree() {
        let world = World::of(Plan {
            breaking_pairs: 1,
            ..Plan::default()
        });
        world.first_is_on_the_default_branch_and_second_on_its_own();
        assert!(world.passes());
        world.git(&["merge", "-q", "--no-edit", BRANCH]);
        assert!(!world.passes());
        world.commits_the_work_of(1);
        assert!(world.passes());
    }

    #[test]
    fn a_change_already_in_the_tree_is_said_to_have_no_fix() {
        let world = World::of(Plan {
            independent: 1,
            ..Plan::default()
        });
        world.commits_the_work_of(0);
        let Worked::Cant(why) = world.works(0) else {
            panic!("the second session changed nothing and still said it was done");
        };
        assert!(why.contains("the script has no fix for it"), "{why}");
    }
}
