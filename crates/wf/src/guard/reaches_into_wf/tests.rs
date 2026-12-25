use std::path::{Path, PathBuf};

use super::calls::{Reach, reaches};
use super::services::{Ended, Is, may_take_in};
use super::{guard, named_in_services};
use crate::guard::{Asked, Example, faults};
use crate::hook::Event;

fn reached_by(command: &str, folder: &Path) -> Vec<Reach> {
    let event = Event {
        folder: folder.to_path_buf(),
        ..Example::runs(command).event()
    };
    reaches(&Asked::of(&event, None).unwrap())
}

#[test]
fn the_guard_is_right_about_its_own_examples() {
    assert_eq!(faults(&[guard()]), [""; 0]);
}

#[test]
fn a_service_is_told_apart_by_what_it_is_and_whose() {
    let store = "0193b3c4-0000-7000-8000-00000a1b2c3d";
    assert_eq!(named_in_services(store), "0a1b2c3d");
    let ends = |command: &str| -> Vec<Ended> {
        reached_by(command, Path::new("/nowhere"))
            .into_iter()
            .filter_map(|reach| match reach {
                Reach::Service(ended) => Some(ended),
                _ => None,
            })
            .collect()
    };
    let one = |unit: &str, is| Ended::One {
        unit: unit.to_owned(),
        is,
        of: String::from("0a1b2c3d"),
    };
    assert_eq!(
        ends(
            "systemctl --user -s KILL kill wf-0a1b2c3d-3 wf-keeper-0a1b2c3d.service wf-at-0a1b2c3d-4 wf-t3-bridge.service"
        ),
        [
            one("wf-0a1b2c3d-3", Is::Job(3)),
            one("wf-keeper-0a1b2c3d.service", Is::Keeper),
            one("wf-at-0a1b2c3d-4", Is::Planned(4)),
        ]
    );
    assert_eq!(ends("systemctl --user stop 'paper-*' $SERVICE"), []);
    for (literal, taken) in [
        ("wf-", true),
        ("", true),
        ("wf-0a1b2c3d-3", true),
        ("wf-keeper-", true),
        ("wf-0a1b2c3e", false),
    ] {
        assert_eq!(may_take_in(literal, "0a1b2c3d"), taken, "{literal}");
    }
}

#[test]
fn a_call_reaches_the_places_it_changes_and_none_it_reads() {
    let world = tempfile::tempdir().unwrap();
    let top = world.path().canonicalize().unwrap();
    std::fs::create_dir_all(top.join("state/jobs")).unwrap();
    std::os::unix::fs::symlink(top.join("state"), top.join("link")).unwrap();
    let place = |path: &str| Reach::Place(top.join(path));
    let database = |path: &str| Reach::Database(top.join(path));
    let cases: [(&str, Vec<Reach>); 14] = [
        ("rm -rf state/jobs/*", vec![place("state/jobs/*")]),
        ("rm link", vec![place("link")]),
        ("rm link/a", vec![place("state/a")]),
        ("echo a > link/a", vec![place("state/a")]),
        ("cp *.db state/jobs", vec![place("state/jobs")]),
        ("cp state/state.db copy", vec![place("copy")]),
        ("dd if=state/a of=state/b", vec![place("state/b")]),
        ("find state -name a -delete", vec![place("state")]),
        ("find state -name a", vec![]),
        (
            "sqlite3 -cmd '.timeout 1' state/a 'x'",
            vec![database("state/a")],
        ),
        ("sqlite3 state/a -readonly 'x'", vec![]),
        (
            "sqlite3 'file:state/a?cache=shared' 'x'",
            vec![database("state/a")],
        ),
        ("DB=state/a; sqlite3 \"$DB\" 'x'", vec![database("state/a")]),
        ("cat state/a | head", vec![]),
    ];
    for (command, wanted) in cases {
        assert_eq!(reached_by(command, &top), wanted, "{command}");
    }
}

#[test]
fn a_branch_moved_from_elsewhere_reaches_the_work_tree_that_has_it_out() {
    let world = tempfile::tempdir().unwrap();
    let top = world.path().canonicalize().unwrap().join("repo");
    let git = |args: &[&str]| {
        let ran = std::process::Command::new("git")
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .current_dir(&top)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
    };
    std::fs::create_dir(&top).unwrap();
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "first"]);
    git(&["worktree", "add", "-q", "-b", "topic", "../one"]);
    let tree: PathBuf = top.with_file_name("one");
    let reaches_it =
        |command: &str| reached_by(command, &top).contains(&Reach::Place(tree.clone()));
    for command in [
        "git branch -M topic other",
        "git update-ref refs/heads/topic HEAD~1",
        "git worktree remove ../one",
        "git -C ../one commit -am a",
        "cd ../one && git reset --hard",
    ] {
        assert!(reaches_it(command), "{command}");
    }
    for command in [
        "git branch -D other",
        "git -C ../one status",
        "git -C ../one log",
        "git -C ../one fetch origin",
    ] {
        assert!(!reaches_it(command), "{command}");
    }
}
