#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use synthetic::{BRANCH, CHECK, Change, ChangeId, Edit, Kind, Meeting, Plan, Repository, Script};
use tempfile::TempDir;

const SEEDS: std::ops::Range<u64> = 0..4;

struct World {
    script: Script,
    repository: Repository,
    _dir: TempDir,
}

struct Ran {
    passed: bool,
    said: String,
}

fn run(dir: &Path, program: &str, args: &[&str]) -> Ran {
    let output = Command::new(program)
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "test@localhost")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@localhost")
        .output()
        .unwrap();
    Ran {
        passed: output.status.success(),
        said: format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    }
}

impl World {
    fn of(plan: &Plan) -> World {
        let dir = tempfile::tempdir().unwrap();
        let script = Script::generate(plan);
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

    fn git(&self, args: &[&str]) -> String {
        let ran = run(self.tree(), "git", args);
        assert!(ran.passed, "git {args:?}: {}", ran.said);
        ran.said.trim().to_owned()
    }

    fn check(&self) -> Ran {
        run(self.tree(), CHECK[0], &CHECK[1..])
    }

    fn assert_passes(&self, when: &str) {
        let ran = self.check();
        assert!(ran.passed, "the check failed {when}: {}", ran.said);
    }

    fn back_to_base(&self) {
        self.git(&["checkout", "-q", "--force", "--detach", &self.base()]);
    }

    fn base(&self) -> String {
        self.repository.base_commit.clone()
    }

    fn commit_each_on_its_own_branch(&self) {
        for change in self.script.changes() {
            self.git(&["checkout", "-q", "-b", change.id.as_str(), &self.base()]);
            change.commit(self.tree()).unwrap();
        }
        self.back_to_base();
    }

    fn merge(&self, id: &ChangeId) -> Ran {
        run(
            self.tree(),
            "git",
            &["merge", "-q", "--no-ff", "--no-edit", id.as_str()],
        )
    }

    fn assert_merges(&self, id: &ChangeId) {
        let ran = self.merge(id);
        assert!(ran.passed, "{id} did not merge: {}", ran.said);
    }

    fn pairs(&self) -> Vec<(&Change, &Change)> {
        self.script
            .changes()
            .iter()
            .filter_map(|change| match &change.kind {
                Kind::SameFile { with, .. } | Kind::Breaks { with } => {
                    Some((change, self.script.change(with).unwrap()))
                }
                Kind::Independent | Kind::Chained { .. } | Kind::Crowd { .. } => None,
            })
            .collect()
    }

    fn passes_alone(&self, change: &Change) {
        self.git(&["checkout", "-q", "--detach", change.id.as_str()]);
        self.assert_passes(&format!("with {} alone", change.id));
        assert!(change.is_held_by(self.tree()).unwrap());
    }
}

fn orders(changes: &[Change]) -> Vec<Vec<&Change>> {
    let Some((first, rest)) = changes.split_first() else {
        return vec![Vec::new()];
    };
    orders(rest)
        .into_iter()
        .flat_map(|order| {
            (0..=order.len()).map(move |at| {
                let mut with_first = order.clone();
                with_first.insert(at, first);
                with_first
            })
        })
        .collect()
}

fn paths(change: &Change) -> Vec<&str> {
    change.edits.iter().map(Edit::path).collect()
}

#[test]
fn independent_changes_merge_in_every_order_and_pass_after_each() {
    let world = World::of(&Plan {
        seed: 7,
        independent: 4,
        ..Plan::default()
    });
    world.assert_passes("on the base");
    world.commit_each_on_its_own_branch();
    let orders = orders(world.script.changes());
    assert_eq!(orders.len(), 24);
    for order in orders {
        world.back_to_base();
        for change in order {
            world.assert_merges(&change.id);
            world.assert_passes(&format!("after {}", change.id));
        }
        for change in world.script.changes() {
            assert!(change.is_held_by(world.tree()).unwrap());
        }
    }
}

#[test]
fn a_chained_change_without_the_one_before_it_fails_and_names_it() {
    for seed in SEEDS {
        let world = World::of(&Plan {
            seed,
            independent: 2,
            chain_lengths: vec![4],
            ..Plan::default()
        });
        let chain: Vec<&Change> = world
            .script
            .changes()
            .iter()
            .filter(|change| matches!(change.kind, Kind::Chained { .. }))
            .collect();
        assert_eq!(chain.len(), 4);
        assert_eq!(chain[0].kind, Kind::Chained { after: None });
        for (at, change) in chain.iter().enumerate().skip(1) {
            let before = chain[at - 1];
            assert_eq!(
                change.kind,
                Kind::Chained {
                    after: Some(before.id.clone())
                }
            );
            world.git(&["clean", "-qfd"]);
            for earlier in &chain[..at - 1] {
                earlier.apply(world.tree()).unwrap();
            }
            world.assert_passes("before the gap");
            change.apply(world.tree()).unwrap();
            let ran = world.check();
            assert!(!ran.passed, "{} passed without {}", change.id, before.id);
            let missing = format!("missing change: {} ({})", before.title, before.id);
            assert!(ran.said.contains(&missing), "{}", ran.said);
            before.apply(world.tree()).unwrap();
            world.assert_passes("with the gap filled");
        }
    }
}

#[test]
fn a_breaking_pair_passes_alone_merges_cleanly_and_then_fails_until_it_is_repaired() {
    for seed in SEEDS {
        let world = World::of(&Plan {
            seed,
            breaking_pairs: 2,
            ..Plan::default()
        });
        world.commit_each_on_its_own_branch();
        let pairs = world.pairs();
        assert_eq!(pairs.len(), 4);
        for (one, other) in pairs {
            world.passes_alone(one);
            world.assert_merges(&other.id);
            assert!(one.is_held_by(world.tree()).unwrap());
            assert!(other.is_held_by(world.tree()).unwrap());
            let ran = world.check();
            assert!(!ran.passed, "{} and {} passed", one.id, other.id);
            assert!(ran.said.contains("which no file in terms/ defines"));
            world.script.repair(world.tree(), &one.id).unwrap();
            world.assert_passes("with a breaking pair repaired");
            world.back_to_base();
        }
    }
}

#[test]
fn a_merging_pair_edits_one_file_and_passes_together() {
    for seed in SEEDS {
        let world = World::of(&Plan {
            seed,
            merging_pairs: 2,
            ..Plan::default()
        });
        world.commit_each_on_its_own_branch();
        let pairs = world.pairs();
        assert_eq!(pairs.len(), 4);
        for (one, other) in pairs {
            assert_eq!(paths(one), paths(other));
            world.passes_alone(one);
            world.assert_merges(&other.id);
            world.assert_passes("with both of a merging pair");
            assert!(one.is_held_by(world.tree()).unwrap());
            assert!(other.is_held_by(world.tree()).unwrap());
        }
    }
}

#[test]
fn a_conflicting_pair_conflicts_and_settles_to_a_tree_with_both() {
    for seed in SEEDS {
        let world = World::of(&Plan {
            seed,
            conflicting_pairs: 2,
            ..Plan::default()
        });
        world.commit_each_on_its_own_branch();
        let pairs = world.pairs();
        assert_eq!(pairs.len(), 4);
        for (one, other) in pairs {
            world.passes_alone(one);
            assert!(!world.merge(&other.id).passed);
            let unmerged = world.git(&["diff", "--name-only", "--diff-filter=U"]);
            assert!(paths(one).contains(&unmerged.as_str()), "{unmerged}");
            assert!(paths(other).contains(&unmerged.as_str()), "{unmerged}");
            assert!(!world.check().passed, "the check took conflict markers");
            for side in ["--ours", "--theirs"] {
                world.git(&["checkout", side, "--", &unmerged]);
                assert!(!world.check().passed, "the check took {side} alone");
            }
            world
                .script
                .settle(world.tree(), &one.id, &other.id)
                .unwrap();
            world.assert_passes("on the settled tree");
            assert!(one.is_held_by(world.tree()).unwrap());
            assert!(other.is_held_by(world.tree()).unwrap());
            world.git(&["add", "--all"]);
            world.git(&["commit", "-q", "--no-edit"]);
        }
    }
}

#[test]
fn a_crowd_conflicts_two_by_two_and_the_check_passes_with_either_side_lost() {
    for seed in SEEDS {
        let world = World::of(&Plan {
            seed,
            crowds: vec![3],
            ..Plan::default()
        });
        world.commit_each_on_its_own_branch();
        let crowd = world.script.changes();
        for (one, other) in [(0, 1), (1, 2), (2, 0)].map(|(a, b)| (&crowd[a], &crowd[b])) {
            assert_eq!(paths(one), paths(other));
            world.passes_alone(one);
            assert!(!world.merge(&other.id).passed);
            assert!(!world.check().passed, "the check took conflict markers");
            for (side, kept, lost) in [("--ours", one, other), ("--theirs", other, one)] {
                world.git(&["checkout", side, "--", paths(one)[0]]);
                world.assert_passes(&format!("with {} lost", lost.id));
                assert!(kept.is_held_by(world.tree()).unwrap());
                assert!(!lost.is_held_by(world.tree()).unwrap());
            }
            one.apply(world.tree()).unwrap();
            world.assert_passes("with both");
            assert!(one.is_held_by(world.tree()).unwrap());
            assert!(other.is_held_by(world.tree()).unwrap());
            world.git(&["merge", "--abort"]);
        }
    }
}

#[test]
fn settle_refuses_two_changes_that_do_not_conflict() {
    let world = World::of(&Plan {
        merging_pairs: 1,
        conflicting_pairs: 2,
        ..Plan::default()
    });
    let refuses = |one: &ChangeId, other: &ChangeId| {
        let said = world
            .script
            .settle(world.tree(), one, other)
            .unwrap_err()
            .to_string();
        assert!(said.contains("makes no conflict between"), "{said}");
    };
    for (one, other) in world.pairs() {
        refuses(&one.id, &one.id);
        if matches!(
            one.kind,
            Kind::SameFile {
                meeting: Meeting::Merges,
                ..
            }
        ) {
            refuses(&one.id, &other.id);
        }
    }
}

#[test]
fn repair_refuses_a_change_that_breaks_no_other() {
    let world = World::of(&Plan {
        independent: 1,
        ..Plan::default()
    });
    let said = world
        .script
        .repair(world.tree(), &world.script.changes()[0].id)
        .unwrap_err()
        .to_string();
    assert!(said.contains("the script has no repair for c001"), "{said}");
}

#[test]
fn only_the_named_pairs_and_chains_of_a_mixed_script_affect_each_other() {
    for seed in SEEDS {
        let world = World::of(&Plan {
            seed,
            independent: 4,
            merging_pairs: 2,
            conflicting_pairs: 2,
            chain_lengths: vec![3, 2],
            breaking_pairs: 2,
            crowds: vec![3],
        });
        assert_eq!(world.script.changes().len(), 24);
        world.commit_each_on_its_own_branch();
        let mut merged: Vec<&ChangeId> = Vec::new();
        for change in world.script.changes() {
            let clashes = match &change.kind {
                Kind::Breaks { with }
                | Kind::SameFile {
                    with,
                    meeting: Meeting::Conflicts,
                } => merged.contains(&with),
                Kind::Crowd { with } => with.iter().any(|other| merged.contains(&other)),
                _ => false,
            };
            if !clashes {
                world.assert_merges(&change.id);
                world.assert_passes(&format!("after {}", change.id));
                merged.push(&change.id);
            }
        }
        assert_eq!(merged.len(), 18);
    }
}

fn commits_of(seed: u64) -> Vec<String> {
    let world = World::of(&Plan {
        seed,
        independent: 2,
        merging_pairs: 1,
        conflicting_pairs: 1,
        chain_lengths: vec![2],
        breaking_pairs: 1,
        crowds: vec![2],
    });
    let mut commits = vec![world.base()];
    for change in world.script.changes() {
        world.git(&["checkout", "-q", "--detach", &world.base()]);
        commits.push(change.commit(world.tree()).unwrap());
    }
    commits
}

#[test]
fn a_seed_gives_the_same_commits_each_time_and_another_seed_gives_others() {
    let first = commits_of(3);
    assert_eq!(first, commits_of(3));
    assert!(commits_of(4).iter().all(|commit| !first.contains(commit)));
}

#[test]
fn the_remote_and_the_clone_start_at_the_same_commit() {
    let world = World::of(&Plan::default());
    let remote_tip = run(
        &world.repository.remote,
        "git",
        &["rev-parse", &format!("refs/heads/{BRANCH}")],
    );
    assert_eq!(remote_tip.said.trim(), world.base());
    assert_eq!(world.git(&["rev-parse", "origin/HEAD"]), world.base());
    assert_eq!(world.git(&["branch", "--show-current"]), BRANCH);
    assert_eq!(
        PathBuf::from(world.git(&["remote", "get-url", "origin"])),
        world.repository.remote
    );
    assert_eq!(world.git(&["status", "--porcelain"]), "");
}

#[test]
fn applying_a_change_twice_leaves_the_tree_as_applying_it_once() {
    let world = World::of(&Plan {
        independent: 1,
        merging_pairs: 1,
        conflicting_pairs: 1,
        breaking_pairs: 1,
        ..Plan::default()
    });
    for change in world.script.changes() {
        assert!(!change.is_held_by(world.tree()).unwrap());
        change.commit(world.tree()).unwrap();
        change.apply(world.tree()).unwrap();
        assert_eq!(world.git(&["status", "--porcelain"]), "");
    }
}
