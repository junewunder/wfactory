use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use lane::MadeAgain;

use super::Factory;
use crate::commands::open_store;
use crate::output::Render;

fn git(dir: &Path, args: &[&str]) {
    let ran = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
}

fn says(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "{part:?} is not in {text}");
    }
}

#[test]
fn the_list_and_the_cleaning_say_what_goes_what_stays_and_what_each_tree_holds() {
    let held = tempfile::tempdir().unwrap();
    let base = held.path().canonicalize().unwrap();
    let (root, state): (PathBuf, PathBuf) = (base.join("checkout"), base.join("state"));
    git(&base, &["init", "-q", "-b", "main", "checkout"]);
    std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "first"]);
    for name in ["empty", "works"] {
        let path = format!("../{name}");
        git(&root, &["worktree", "add", "-q", "--detach", &path]);
        std::fs::create_dir(base.join(name).join("target")).unwrap();
        std::fs::write(base.join(name).join("target/large"), vec![7; 20_000]).unwrap();
    }
    std::fs::write(base.join("works/idea.txt"), "text").unwrap();
    std::fs::create_dir(&state).unwrap();
    let written = base.join("works/.git").metadata().unwrap();
    let made = Timestamp::try_from(written.modified().unwrap()).unwrap();
    let now = made + SignedDuration::from_hours(8 * 24);
    drop(open_store(&state, now).unwrap());

    let unnamed = Factory::new("f").trees_listed(&root, &state, now).unwrap();
    says(
        &unnamed.human(),
        &["Factory::builds_make_again", "ignored target ("],
    );
    let factory = Factory::new("f").builds_make_again(MadeAgain::new(["target"]).unwrap());
    let listed = factory.trees_listed(&root, &state, now).unwrap().human();
    says(
        &listed,
        &[
            "in 3 work trees\n",
            "in main, no session on record\n",
            "  can go: it holds nothing\n",
            "  holds 1 uncommitted file: idea.txt\n  build target (",
            "  its builds can go: it holds work and had no session for 8 days\n",
        ],
    );
    let would = factory.trees_cleaned(&root, false, &state, now).unwrap();
    says(
        &would.human(),
        &[
            "would remove:\n",
            "would delete the builds in:\n",
            "nothing is removed without --yes",
        ],
    );
    assert!(base.join("empty/target/large").exists());
    let done = factory.trees_cleaned(&root, true, &state, now).unwrap();
    says(
        &done.human(),
        &[
            "removed:\n",
            "deleted the builds in:\n",
            "stays:\n",
            "it is the main checkout",
            "freed ",
        ],
    );
    let shown = serde_json::to_value(&done).unwrap();
    assert_eq!(shown["trees"][1]["removed"], true, "{shown:#}");
    assert!(!base.join("empty").exists() && !base.join("works/target").exists());
    assert!(base.join("works/idea.txt").exists());
}
