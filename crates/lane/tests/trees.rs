#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use jiff::{SignedDuration, Timestamp};
use lane::{
    BUILDS_GO_AFTER, BranchTrees, Cleaned, DEFAULT_GIT_LIMIT, MadeAgain, Repo, Tree, TreeFate,
    TreeKept, Trees,
};
use os::Process;
use store::Store;
use support::git;
use tracker::{OpenedSessions, Reached, ReachedBy};

const IGNORES: &str = "target/\n.env\nnode_modules/\n";

struct World {
    held: tempfile::TempDir,
    names: Option<MadeAgain>,
}

struct Stopped(Child);

impl Drop for Stopped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl World {
    fn new() -> World {
        let world = World {
            held: tempfile::tempdir().unwrap(),
            names: Some(MadeAgain::new(["target", "**/node_modules"]).unwrap()),
        };
        std::fs::create_dir(world.root()).unwrap();
        git(&world.root(), &["init", "-q", "-b", "main"]);
        std::fs::write(world.root().join(".gitignore"), IGNORES).unwrap();
        std::fs::write(world.root().join("tracked"), "one\n").unwrap();
        writes(&world.root(), "web/package.json");
        git(&world.root(), &["add", "-A"]);
        git(&world.root(), &["commit", "-q", "-m", "first"]);
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.held.path().canonicalize().unwrap().join(name)
    }

    fn root(&self) -> PathBuf {
        self.at("checkout")
    }

    fn state_dir(&self) -> PathBuf {
        self.at("state")
    }

    fn tree(&self, name: &str) -> PathBuf {
        let path = self.at(name);
        let shown = path.to_str().unwrap();
        git(
            &self.root(),
            &["worktree", "add", "-q", "--detach", shown, "main"],
        );
        path
    }

    fn tree_with(&self, name: &str, files: &[&str]) -> PathBuf {
        let path = self.tree(name);
        for file in files {
            writes(&path, file);
        }
        path
    }

    fn just_now(&self) -> Timestamp {
        let written = self.root().join(".git/HEAD").metadata().unwrap();
        Timestamp::try_from(written.modified().unwrap()).unwrap()
    }

    fn after_a_week(&self) -> Timestamp {
        self.just_now() + BUILDS_GO_AFTER + SignedDuration::from_hours(1)
    }

    fn store(&self) -> Store {
        std::fs::create_dir_all(self.state_dir()).unwrap();
        Store::open(
            &self.state_dir().join("state.db"),
            uuid::Uuid::from_u128(support::STORE_ID),
        )
        .unwrap()
    }

    fn session(&self, checkout: &Path, seen: Timestamp, ends: bool) {
        let mut store = self.store();
        let session = checkout.display().to_string();
        let reached = Reached {
            app: "claude",
            session: &session,
            thread: None,
            checkout,
            process: Process::running(std::process::id()),
            parent: None,
            by: ReachedBy::Hooks,
        };
        let mut sessions = OpenedSessions::new(&mut store);
        sessions.hook_ran(&reached, seen).unwrap();
        if ends {
            sessions.end("claude", &session, seen).unwrap();
        }
    }

    fn with<T>(&self, now: Timestamp, work: impl FnOnce(&Trees<'_>) -> T) -> T {
        work(&Trees {
            store: &self.store(),
            state_dir: &self.state_dir(),
            repo: &Repo::new(self.root()),
            made_again: self.names.as_ref(),
            git_limit: DEFAULT_GIT_LIMIT,
            now,
        })
    }

    fn lists(&self, now: Timestamp) -> Vec<Tree> {
        self.with(now, |trees| trees.list().unwrap())
    }

    fn cleans(&self, now: Timestamp) -> Vec<Cleaned> {
        self.with(now, |trees| trees.clean().unwrap())
    }
}

fn writes(tree: &Path, file: &str) {
    let path = tree.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, vec![7; 20_000]).unwrap();
}

fn commits(tree: &Path) {
    git(tree, &["commit", "-q", "--allow-empty", "-m", "more"]);
}

fn works_in(folder: &Path) -> Stopped {
    let child = Command::new("sleep")
        .arg("600")
        .current_dir(folder)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    Stopped(child)
}

fn tree_at<'a>(trees: &'a [Tree], path: &Path) -> &'a Tree {
    trees.iter().find(|tree| tree.path == path).unwrap()
}

fn done_at<'a>(cleaned: &'a [Cleaned], path: &Path) -> &'a Cleaned {
    let done = cleaned.iter().find(|one| one.tree.path == path).unwrap();
    assert_eq!(done.failed, None);
    done
}

#[track_caller]
fn stays_and_holds(world: &World, path: &Path, held: &str) {
    let cleaned = world.cleans(world.after_a_week());
    let done = done_at(&cleaned, path);
    assert!(!done.removed && path.exists(), "{done:?}");
    let holds = done.tree.holds.join("; ");
    assert!(holds.contains(held), "{held:?} is not in {holds:?}");
}

#[test]
fn a_tree_that_holds_nothing_goes_with_its_build_and_the_main_checkout_and_branches_stay() {
    let world = World::new();
    let empty = world.tree_with("empty", &["target/large", "web/node_modules/one"]);
    let on_a_branch = world.tree("on-a-branch");
    git(&on_a_branch, &["switch", "-q", "-c", "chat"]);
    let now = world.just_now();
    let listed = world.lists(now);
    assert_eq!(tree_at(&listed, &empty).fate, TreeFate::Goes);
    assert_eq!(tree_at(&listed, &empty).in_default_branch, Some(true));
    assert!(tree_at(&listed, &empty).size.bytes >= 40_000);
    assert_eq!(tree_at(&listed, &world.root()).fate, TreeFate::Stays);
    assert!(
        empty.join("target/large").exists(),
        "a list removes nothing"
    );

    let cleaned = world.cleans(now);
    for path in [&empty, &on_a_branch] {
        assert!(done_at(&cleaned, path).removed && !path.exists());
    }
    assert!(world.root().join("tracked").exists());
    let branches = git(
        &world.root(),
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    );
    assert_eq!(branches, "chat\nmain");
    assert_eq!(world.lists(now).len(), 1);
}

#[test]
fn a_tree_with_one_untracked_file_stays_whatever_git_is_set_to_show() {
    let world = World::new();
    git(
        &world.root(),
        &["config", "status.showUntrackedFiles", "no"],
    );
    let path = world.tree_with("one", &["notes/idea.txt"]);
    stays_and_holds(&world, &path, "1 uncommitted file: notes/idea.txt");
}

#[test]
fn a_detached_commit_on_no_branch_keeps_its_tree_and_is_named() {
    let world = World::new();
    let path = world.tree("detached");
    commits(&path);
    let head = git(&path, &["rev-parse", "--short=9", "HEAD"]);
    stays_and_holds(
        &world,
        &path,
        &format!("1 commit that main lacks, up to {head}, on no branch"),
    );
}

#[test]
fn work_that_git_status_does_not_show_keeps_its_tree() {
    let world = World::new();
    let hidden = world.tree("hidden");
    git(&hidden, &["update-index", "--skip-worktree", "tracked"]);
    std::fs::write(hidden.join("tracked"), "mine\n").unwrap();
    stays_and_holds(&world, &hidden, "told not to look at for changes: tracked");

    let halfway = world.tree("halfway");
    let git_dir = git(&halfway, &["rev-parse", "--absolute-git-dir"]);
    std::fs::create_dir(Path::new(&git_dir).join("rebase-merge")).unwrap();
    stays_and_holds(&world, &halfway, "a rebase under way");

    let outer = world.tree_with("outer", &["target/large"]);
    let inner = outer.join("target/inner");
    git(
        &world.root(),
        &["worktree", "add", "-q", "--detach", inner.to_str().unwrap()],
    );
    git(
        &world.root(),
        &["worktree", "lock", inner.to_str().unwrap()],
    );
    stays_and_holds(&world, &outer, "other work trees: ");
    assert!(inner.join("tracked").exists());
}

#[test]
fn an_idle_tree_with_work_loses_its_builds_and_keeps_what_no_build_makes_again() {
    let world = World::new();
    let files = ["target/large", ".env", "idea.txt"];
    let path = world.tree_with("idle", &files);
    let only_env = world.tree_with("only-env", &["target/large", ".env"]);
    for now in [world.just_now(), world.after_a_week()] {
        let week = now != world.just_now();
        let cleaned = world.cleans(now);
        for path in [&path, &only_env] {
            let done = done_at(&cleaned, path);
            assert_eq!(done.bytes_freed >= 20_000, week, "{done:?}");
            assert_eq!(path.join("target").exists(), !week);
            assert!(!done.removed && path.join(".env").exists());
        }
        assert!(path.join("idea.txt").exists());
    }
}

#[test]
fn a_session_heard_within_the_week_keeps_the_builds_of_an_old_tree() {
    let world = World::new();
    let path = world.tree_with("used", &["target/large", "idea.txt"]);
    let now = world.after_a_week();
    world.session(&path, now - SignedDuration::from_hours(24), true);
    let done = world.cleans(now);
    assert_eq!(done_at(&done, &path).bytes_freed, 0);
    assert!(path.join("target/large").exists());
    let heard = done_at(&done, &path).tree.last_session.clone().unwrap();
    assert!(!heard.open);
    let later = now + BUILDS_GO_AFTER;
    assert!(done_at(&world.cleans(later), &path).bytes_freed > 0);
}

#[test]
fn with_nothing_named_builds_are_only_listed() {
    let mut world = World::new();
    world.names = None;
    let path = world.tree_with("built", &["target/large"]);
    stays_and_holds(&world, &path, "target");
    assert!(path.join("target/large").exists());
    let listed = world.lists(world.after_a_week());
    let tree = tree_at(&listed, &path);
    assert_eq!((tree.builds.len(), tree.other_ignored.len()), (0, 1));
    assert!(tree.other_ignored[0].bytes >= 20_000);
}

#[test]
fn a_folder_of_ignored_files_only_is_kept_whole_where_it_is_not_named_itself() {
    let world = World::new();
    let path = world.tree_with("left", &["old/node_modules/one", "old/.env"]);
    stays_and_holds(&world, &path, "made again by a build: old");
    assert!(path.join("old/node_modules/one").exists());
}

#[test]
fn a_tree_in_use_is_left_alone_with_its_builds() {
    let world = World::new();
    let now = world.after_a_week();
    let opened = world.tree_with("opened", &["target/large"]);
    world.session(&opened.join("target"), world.just_now(), false);
    let worked_in = world.tree_with("worked-in", &["target/large", "idea.txt"]);
    let _works = works_in(&worked_in.join("target"));
    let locked = world.tree_with("locked", &["target/large"]);
    git(
        &world.root(),
        &["worktree", "lock", locked.to_str().unwrap()],
    );
    let of_wf = world.tree_with("state/work/unit-1-a1", &["target/large"]);
    let cleaned = world.cleans(now);
    for (path, because) in [
        (&opened, "is open in it"),
        (&worked_in, "works in it (`sleep 600`)"),
        (&locked, "locked in git"),
        (&of_wf, "wf's own"),
    ] {
        let done = done_at(&cleaned, path);
        assert!(done.tree.because.contains(because), "{done:?}");
        assert!(!done.removed && path.join("target/large").exists());
    }
}

#[test]
fn a_commit_made_after_the_listing_keeps_its_tree() {
    let world = World::new();
    let path = world.tree("late");
    let now = world.just_now();
    assert_eq!(tree_at(&world.lists(now), &path).fate, TreeFate::Goes);
    commits(&path);
    stays_and_holds(&world, &path, "1 commit that main lacks");
}

#[test]
fn a_folder_that_is_gone_or_was_replaced_is_told_and_left_to_git() {
    let world = World::new();
    let gone = world.tree("gone");
    commits(&gone);
    std::fs::remove_dir_all(&gone).unwrap();
    let replaced = world.root().join("replaced");
    git(
        &world.root(),
        &["worktree", "add", "-q", "--detach", "replaced"],
    );
    std::fs::remove_file(replaced.join(".git")).unwrap();
    let cleaned = world.cleans(world.after_a_week());
    let tree = &done_at(&cleaned, &gone).tree;
    assert!(tree.gone && tree.because.contains("its folder is gone"));
    assert!(tree.holds[0].contains("on no branch"), "{tree:?}");
    let tree = &done_at(&cleaned, &replaced).tree;
    assert!(tree.because.contains("another checkout"), "{tree:?}");
    assert!(replaced.join("tracked").exists());
    assert_eq!(world.lists(world.just_now()).len(), 3);
}

#[test]
fn a_finished_branch_loses_its_tree_with_ignored_files_once_no_session_is_open_in_it() {
    let world = World::new();
    let path = world.tree_with("late", &[".env"]);
    git(&path, &["switch", "-q", "-c", "late"]);
    commits(&path);
    let ends = |ends: bool| {
        world.session(&path, world.just_now(), ends);
        let (root, state_dir, store) = (world.root(), world.state_dir(), world.store());
        let trees = BranchTrees {
            root: &root,
            state_dir: &state_dir,
            store: Some(&store),
            git_limit: DEFAULT_GIT_LIMIT,
        };
        let on = trees.on("late").unwrap().trees;
        let [tree] = on.as_slice() else {
            panic!("{on:?}");
        };
        assert_eq!(tree.path, path);
        trees.remove("late", tree).unwrap()
    };
    let kept = ends(false);
    assert!(
        matches!(&kept, Some(TreeKept::InUse { why, .. }) if why.contains("is open in it")),
        "{kept:?}"
    );
    assert!(path.join(".env").exists());
    assert_eq!(ends(true), None);
    assert!(!path.exists());
}

#[test]
fn a_removal_that_stops_at_the_ignored_files_leaves_a_tree_the_next_call_removes() {
    let world = World::new();
    let path = world.tree_with("late", &["target/stuck/large"]);
    git(&path, &["switch", "-q", "-c", "late"]);
    let (root, state_dir) = (world.root(), world.state_dir());
    std::fs::create_dir_all(&state_dir).unwrap();
    let trees = BranchTrees {
        root: &root,
        state_dir: &state_dir,
        store: None,
        git_limit: DEFAULT_GIT_LIMIT,
    };
    let removes = || trees.remove("late", &trees.on("late").unwrap().trees[0]);
    let stuck = path.join("target/stuck");
    let writable = stuck.metadata().unwrap().permissions();
    let mut read_only = writable.clone();
    read_only.set_readonly(true);
    std::fs::set_permissions(&stuck, read_only).unwrap();
    let failed = removes().unwrap_err().to_string();
    assert!(failed.contains("target"), "{failed}");
    assert!(path.join("tracked").exists());
    assert_eq!(git(&path, &["status", "--porcelain"]), "");
    std::fs::set_permissions(&stuck, writable).unwrap();
    assert_eq!(removes().unwrap(), None);
    assert!(!path.exists());
}
