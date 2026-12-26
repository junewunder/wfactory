#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use lane::{Clock, Mode, PrepareTree, Programs};
use support::{Harness, SessionPlan, exited, fix_and_hand_off, git};
use tracker::Tracker;

struct Trees {
    _held: tempfile::TempDir,
    checkout: PathBuf,
    tree: PathBuf,
    kept: PathBuf,
}

impl Trees {
    fn ignoring(rules: &str) -> Trees {
        let held = tempfile::tempdir().unwrap();
        let (checkout, tree) = (held.path().join("main"), held.path().join("tree"));
        write(&checkout.join(".gitignore"), rules);
        write(&checkout.join("src/tracked"), "tracked");
        git(&checkout, &["init", "-q"]);
        git(&checkout, &["add", "-A"]);
        git(&checkout, &["commit", "-q", "-m", "first"]);
        let shown = tree.to_str().unwrap();
        git(&checkout, &["worktree", "add", "-q", "--detach", shown]);
        Trees {
            kept: held.path().join("kept"),
            _held: held,
            checkout,
            tree,
        }
    }

    fn prepare(&self) -> PrepareTree<'_> {
        PrepareTree {
            checkout: &self.checkout,
            tree: &self.tree,
            kept: &self.kept,
        }
    }

    fn main_has(&self, path: &str, text: &str) {
        write(&self.checkout.join(path), text);
    }

    fn assert_nothing_to_commit(&self) {
        git(&self.tree, &["add", "-A"]);
        assert_eq!(git(&self.tree, &["status", "--porcelain"]).trim(), "");
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn refused(answer: Result<(), String>, names: &[&str]) {
    let why = answer.unwrap_err();
    for name in names {
        assert!(why.contains(name), "{name} is not in: {why}");
    }
}

#[test]
fn a_write_to_a_private_copy_leaves_the_main_checkouts_file_as_it_was() {
    let trees = Trees::ignoring("data/\nsettings\n:odd*\n");
    trees.main_has("settings", "main");
    trees.main_has(":odd [1] ä", "main");
    trees.main_has("data/deep/set", "main");
    trees.main_has("elsewhere/set", "main");
    let data = trees.checkout.join("data");
    symlink(trees.checkout.join("elsewhere"), data.join("absolute")).unwrap();
    symlink("../elsewhere/set", data.join("climbs-out")).unwrap();
    symlink("deep/set", data.join("inside")).unwrap();
    let mut read_only = data.join("deep").metadata().unwrap().permissions();
    read_only.set_readonly(true);
    std::fs::set_permissions(data.join("deep"), read_only).unwrap();
    let copy = || {
        trees
            .prepare()
            .copy(&["settings", ":odd [1] ä", "data/"])
            .unwrap()
    };
    copy();
    trees.assert_nothing_to_commit();
    assert_eq!(
        std::fs::read_link(trees.tree.join("data/inside")).unwrap(),
        Path::new("deep/set")
    );
    for file in [
        "settings",
        ":odd [1] ä",
        "data/inside",
        "data/absolute/set",
        "data/climbs-out",
    ] {
        let made = trees.tree.join(file);
        assert_eq!(read(&made), "main", "{file}");
        std::fs::write(&made, "session").unwrap();
        assert_eq!(read(&trees.checkout.join(file)), "main", "{file}");
    }
    assert_eq!(read(&trees.tree.join("data/deep/set")), "session");
    copy();
    assert_eq!(read(&trees.tree.join("data/deep/set")), "main");
}

#[test]
fn a_linked_folder_stays_out_of_commits_whichever_rule_ignores_it() {
    for (rules, linked) in [
        ("data\n", "data"),
        ("data/\n", "data/sets"),
        ("data/*\n", "data/sets"),
        ("data/*/*\n", "data/sets/one"),
    ] {
        let trees = Trees::ignoring(rules);
        trees.main_has("data/sets/one", "main");
        for _ in 0..2 {
            trees.prepare().link(&["data"]).unwrap();
            assert_eq!(read(&trees.tree.join("data/sets/one")), "main");
            assert_eq!(
                std::fs::read_link(trees.tree.join(linked)).unwrap(),
                trees.checkout.join(linked),
                "{rules}"
            );
            trees.assert_nothing_to_commit();
        }
        assert_eq!(read(&trees.checkout.join("data/sets/one")), "main");
    }
}

#[test]
fn a_path_git_tracks_or_does_not_ignore_is_refused_by_name() {
    let trees = Trees::ignoring("data/*\n!data/notes\n");
    trees.main_has("data/set", "main");
    trees.main_has("data/notes", "main");
    trees.main_has("loose", "main");
    for bring in [PrepareTree::link, PrepareTree::copy] {
        let bring = |path| bring(&trees.prepare(), &[path]);
        refused(bring("src/tracked"), &["git tracks src/tracked"]);
        refused(bring("src"), &["git tracks src/tracked"]);
        refused(bring("loose"), &["does not ignore loose", ".gitignore"]);
        refused(bring("data"), &["does not ignore data/notes"]);
        trees.assert_nothing_to_commit();
        bring("data/set").unwrap();
        for outside in ["../main/data", "/etc", ".", "", ".git", ".git/config"] {
            refused(bring(outside), &["cannot be brought in"]);
        }
    }
    assert_eq!(read(&trees.tree.join("src/tracked")), "tracked");
    write(&trees.tree.join("loose"), "session");
    refused(trees.prepare().copy(&["loose"]), &["already has loose"]);
    assert_eq!(read(&trees.tree.join("loose")), "session");
}

#[test]
fn a_missing_path_is_an_error_that_says_to_create_it_unless_it_is_optional() {
    let trees = Trees::ignoring("data/\n");
    let prepare = trees.prepare();
    let create = format!("create {}", trees.checkout.join("data/set").display());
    refused(prepare.link(&["data/set"]), &["data/set is", &create]);
    refused(prepare.copy(&["data/set"]), &["data/set is", &create]);
    prepare.link_if_there(&["data/set"]).unwrap();
    prepare.copy_if_there(&["data/set"]).unwrap();
    assert!(!trees.tree.join("data").exists());
    refused(prepare.copy_if_there(&["src/tracked"]), &["git tracks"]);
    trees.main_has("data/set", "main");
    prepare.copy_if_there(&["data/set"]).unwrap();
    assert_eq!(read(&trees.tree.join("data/set")), "main");
}

#[test]
fn nothing_is_written_through_a_link_into_the_main_checkout() {
    let trees = Trees::ignoring("data\nloop/\n");
    trees.main_has("data/set", "main");
    trees.prepare().link(&["data"]).unwrap();
    refused(trees.prepare().copy(&["data/set"]), &["symbolic link"]);
    assert_eq!(read(&trees.checkout.join("data/set")), "main");
    let itself = PrepareTree {
        tree: &trees.checkout,
        ..trees.prepare()
    };
    refused(itself.copy(&["data"]), &["main checkout itself"]);
    trees.main_has("loop/one", "main");
    symlink(
        trees.checkout.join("loop"),
        trees.checkout.join("loop/back"),
    )
    .unwrap();
    refused(trees.prepare().copy(&["loop"]), &["loop/back", "no end"]);
}

#[test]
fn a_relative_link_in_a_followed_folder_is_judged_from_that_folder() {
    for rules in ["data/\n", "data/*/*\n"] {
        let trees = Trees::ignoring(rules);
        let outside = trees.checkout.with_file_name("outside");
        write(&outside.join("shared/one"), "shared");
        write(&outside.join("sets/deep/two"), "two");
        symlink("../shared/one", outside.join("sets/one")).unwrap();
        symlink("../two", outside.join("sets/deep/up")).unwrap();
        write(&outside.join("sets/two"), "above");
        trees.main_has("data/shared/one", "another file");
        symlink(outside.join("sets"), trees.checkout.join("data/ext")).unwrap();
        trees.prepare().copy(&["data"]).unwrap();
        let made = trees.tree.join("data/ext");
        assert_eq!(read(&made.join("one")), "shared", "{rules}");
        assert!(!made.join("one").is_symlink(), "{rules}");
        assert_eq!(read(&made.join("deep/up")), "above", "{rules}");
        assert!(made.join("deep/up").is_symlink(), "{rules}");
        trees.assert_nothing_to_commit();
    }
}

#[test]
fn a_folder_that_neither_git_nor_wf_made_is_refused() {
    let trees = Trees::ignoring("data\n");
    trees.main_has("data", "main");
    let bare = trees.checkout.with_file_name("bare");
    std::fs::create_dir(&bare).unwrap();
    let prepare = PrepareTree {
        tree: &bare,
        ..trees.prepare()
    };
    refused(prepare.copy(&["data"]), &["neither", "bare"]);
    std::fs::create_dir(bare.join(".git")).unwrap();
    refused(prepare.copy(&["data"]), &["neither", "bare"]);
}

fn brings_in_what_the_project_ignores(tree: &PrepareTree<'_>) -> Result<(), String> {
    tree.link(&["data"])?;
    tree.copy(&["settings"])
}

#[test]
fn what_prepare_brings_in_reaches_the_session_and_not_the_units_commit() {
    let harness = Harness::new();
    support::push_elsewhere(&harness.origin, ".gitignore", "data/\nsettings\n");
    write(&harness.root.join("data/set"), "main");
    write(&harness.root.join("settings"), "main");
    harness.check_ends("suite", vec![exited(0)]);
    Tracker::new(&mut harness.store())
        .add("fix", "Fix it.", "unit", harness.clock.now())
        .unwrap();
    harness.plan(SessionPlan {
        copies: vec![(String::from("data/set"), String::from("seen"))],
        writes: vec![(String::from("settings"), String::from("session"))],
        ..SessionPlan::done("hello, world")
    });
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.prepare = Some(brings_in_what_the_project_ignores);
    let programs = Programs::new().with("unit", fix_and_hand_off);
    let settled = lane::work(&mut setup, &programs, Mode::Once).unwrap();
    assert_eq!(settled[0].outcome_name(), "handed_off", "{settled:?}");
    let branch = lane::unit_branch(setup.store, tracker::UnitId(1)).unwrap();
    let committed = git(&harness.root, &["ls-tree", "-r", "--name-only", &branch]);
    let holds = |name: &str| committed.lines().any(|line| line == name);
    assert!(holds("seen"), "{committed}");
    assert!(!holds("settings") && !holds("data/set") && !holds("data"));
    assert_eq!(read(&harness.root.join("settings")), "main");
}
