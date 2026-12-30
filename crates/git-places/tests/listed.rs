#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use git_places::{LISTS_TREES, ListedTree, absolute, listed_trees};

fn git(folder: &Path, args: &[&str]) -> Vec<u8> {
    let ran = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
    ran.stdout
}

fn text(answer: Vec<u8>) -> String {
    String::from_utf8(answer).unwrap().trim_end().to_owned()
}

#[test]
fn each_work_tree_is_read_as_it_is_whatever_its_path_and_the_reason_of_its_lock_hold() {
    let temp = tempfile::tempdir().unwrap();
    let world = temp.path().canonicalize().unwrap();
    let main = world.join("main");
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q", "-b", "trunk"]);
    let tree = |path: &Path| ListedTree {
        path: path.to_owned(),
        ..ListedTree::default()
    };
    let on = |branch: &str| Some(format!("refs/heads/{branch}"));
    let listed = |from: &Path| listed_trees(&git(from, &LISTS_TREES));
    let unborn = ListedTree {
        branch: on("trunk"),
        ..tree(&main)
    };
    assert_eq!(listed(&main), std::slice::from_ref(&unborn));

    git(&main, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let head = Some(text(git(&main, &["rev-parse", "HEAD"])));
    let odd = world.join("two\nlines\n\nbranch refs/heads/none\nand \"more\"");
    let plain = world.join("with a space");
    let add = ["worktree", "add", "-q"];
    let add = |rest: &[&str]| git(&main, &[&add, rest].concat());
    add(&["-b", "odd", odd.to_str().unwrap()]);
    add(&["--detach", plain.to_str().unwrap()]);
    let why = "caf\u{e9} \"a\\b\"\n\ttwo \u{1}";
    let lock = ["worktree", "lock"];
    git(
        &main,
        &[&lock[..], &["--reason", why, odd.to_str().unwrap()]].concat(),
    );
    git(&main, &[&lock[..], &[plain.to_str().unwrap()]].concat());
    let expected = [
        ListedTree {
            head: head.clone(),
            ..unborn
        },
        ListedTree {
            head: head.clone(),
            branch: on("odd"),
            locked: Some(why.to_owned()),
            ..tree(&odd)
        },
        ListedTree {
            head,
            locked: Some(String::new()),
            ..tree(&plain)
        },
    ];
    for from in [&main, &odd] {
        let mut found = listed(from);
        found.sort_by_key(|tree| (tree.path != main, tree.path != odd));
        assert_eq!(found, expected);
    }

    let bare = world.join("bare.git");
    git(&world, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    let is_bare = ListedTree {
        is_bare: true,
        ..tree(&bare)
    };
    assert_eq!(listed(&bare), [is_bare]);
}

#[test]
fn a_place_is_named_whole_from_a_folder_below_and_from_a_linked_work_tree() {
    let temp = tempfile::tempdir().unwrap();
    let world = temp.path().canonicalize().unwrap();
    let main = world.join("main");
    let linked = world.join("linked");
    let below = main.join("a/b");
    std::fs::create_dir_all(&below).unwrap();
    git(&main, &["init", "-q"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let shown = linked.to_str().unwrap();
    git(&main, &["worktree", "add", "-q", "--detach", shown]);
    let shared = main.join(".git");
    for from in [&main, &below, &linked] {
        let said = text(git(from, &absolute(&["--git-common-dir"])));
        assert_eq!(PathBuf::from(said), shared, "{from:?}");
    }
    let said = text(git(
        &linked,
        &absolute(&["--git-dir", "--git-path", "index"]),
    ));
    let own = shared.join("worktrees/linked");
    let expected = format!("{}\n{}", own.display(), own.join("index").display());
    assert_eq!(said, expected);
}
