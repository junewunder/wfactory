use std::path::{Path, PathBuf};

use super::calls::{Reach, reaches};
use super::services::{Ended, Is, may_take_in};
use super::{guard, named_in_services};
use crate::guard::{Asked, Example, faults};
use crate::hook::Event;
use crate::report::shell::Scripts;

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
    assert_eq!(
        ends("systemctl --user disable --now wf-at-0a1b2c3d-4.timer"),
        [one("wf-at-0a1b2c3d-4.timer", Is::Planned(4))]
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
fn names_that_find_or_xargs_hands_on_are_the_places_the_command_changes() {
    let world = tempfile::tempdir().unwrap();
    let top = world.path().canonicalize().unwrap();
    std::fs::create_dir_all(top.join("state/jobs")).unwrap();
    let is_in_the_state = |reach: &Reach| match reach {
        Reach::Place(place) | Reach::Database(place) => place.starts_with(top.join("state")),
        _ => false,
    };
    let changes_it = |command: &str| reached_by(command, &top).iter().any(is_in_the_state);
    for command in [
        "find state/jobs -name '*.out' -exec rm {} +",
        "find state -type f -exec rm {} \\;",
        "find state/jobs -type f -execdir rm {} \\;",
        "find state/jobs -type f -ok rm {} \\;",
        "find state/jobs -type f -okdir rm {} \\;",
        "find -L state/jobs -name a -delete",
        "find copies state/jobs -exec grep -q a {} \\; -exec mv {} /elsewhere \\;",
        "find state -name '*.txt' -exec sed -i s/a/b/ {} +",
        "find state -name '*.txt' -exec sh -c 'rm {}' \\;",
        "cd state/jobs && find -name a -exec rm {} +",
        "ls -d state/jobs/* | xargs rm",
        "ls -d state/jobs/* | grep out | head -n 3 | xargs -r rm -f",
        "find state/jobs -print0 | xargs -0 -n1 rm",
        "find state/jobs | xargs -I% mv % /elsewhere",
        "find state/jobs | xargs grep -l failed | xargs rm",
        "echo state/jobs/1.out | xargs rm",
        "bash -c 'ls -d state/jobs/* | xargs rm'",
        "cp -t state/jobs a b",
        "ls state/jobs/* | xargs rm",
        "ls state/jobs | xargs -I{} rm state/jobs/{}",
        "ls state/jobs | xargs -I{} sh -c 'echo a > state/jobs/{}'",
        "ls state/jobs | xargs -I{} grep -l failed state/jobs/{} | xargs rm",
        "ls copies | xargs -I{} cp copies/{} state/jobs/{}",
        "cd state/jobs && ls | xargs rm",
        "cd state/jobs && ls . | xargs rm",
        "find state/jobs -printf '%p\\n' | xargs rm",
        "cd state/jobs && find . -printf '%P\\n' | xargs rm",
        "grep -rl failed state/jobs | xargs rm",
        "grep -rle failed state/jobs | xargs rm",
        "grep -l --regexp failed state/jobs/1.out | xargs rm",
        "grep -L failed -m 1 -- state/jobs/1.out | xargs rm",
        "cd state/jobs && grep -rl failed | xargs rm",
        "cd state/jobs && rg -l failed | xargs rm",
        "rg --files state/jobs | xargs rm",
        "rg -l -g '*.out' failed state/jobs | xargs rm",
    ] {
        assert!(changes_it(command), "{command}");
    }
    for command in [
        "find state/jobs -name '*.out' -exec grep -l failed {} +",
        "find state/jobs -type f -exec cat {} \\;",
        "find state/jobs -type f -exec cp {} /elsewhere \\;",
        "find state/jobs -type f -exec cp -t /elsewhere {} +",
        "find state/jobs -type f -exec sh -c 'cat {} > /elsewhere/a' \\;",
        "find copies -type f -exec rm {} +",
        "ls state/jobs | xargs -I{} echo {}",
        "ls -d state/jobs/* | xargs cat",
        "ls -d state/jobs/* | xargs cp --target-directory=/elsewhere",
        "ls state/jobs; ls copies/* | xargs rm",
        "find state/jobs | xargs cat | xargs rm",
        "ls state/jobs | xargs -I{} mkdir -p /elsewhere/{}",
        "ls state/jobs | xargs -I{} cp state/jobs/{} {}",
        "ls -1 state/jobs/ | xargs -I{} cp state/jobs/{} {}",
        "cd state/jobs && ls | xargs -I{} cp {} ../../{}",
        "ls state/jobs | xargs -I{} sh -c 'tail -n 5 state/jobs/{} > {}'",
        "ls -I state copies | xargs rm",
        "find state/jobs -printf '%f\\n' | xargs -I{} cp state/jobs/{} {}",
        "grep -rl 'state/jobs' docs | xargs sed -i 's#state/jobs#state/runs#'",
        "grep -rl -e state/jobs docs | xargs sed -i s/a/b/",
        "grep -rl --regexp state/jobs docs | xargs sed -i s/a/b/",
        "grep -rlf state/patterns docs | xargs sed -i s/a/b/",
        "rg -l state/state.db crates | xargs sed -i s/a/b/",
        "rg -l state/state.db | xargs sed -i s/a/b/",
        "rg -L state/state.db crates | xargs sed -i s/a/b/",
        "find docs -type f | xargs grep -l state/jobs | xargs sed -i s/a/b/",
    ] {
        assert!(!changes_it(command), "{command}");
    }
}

#[test]
fn a_script_that_hands_names_to_itself_is_read_to_an_end() {
    let world = tempfile::tempdir().unwrap();
    let script = "ls -d state/* | xargs bash again.sh";
    std::fs::write(world.path().join("again.sh"), script).unwrap();
    let event = Event {
        folder: world.path().to_path_buf(),
        ..Example::runs(script).event()
    };
    let scripts = Scripts::default();
    let asked = Asked::of(&event, None).unwrap().opening(&scripts);
    assert_eq!(reaches(&asked), []);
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
    let reaches_it = |command: &str| {
        reached_by(command, &top)
            .iter()
            .any(|reach| matches!(reach, Reach::Place(place) if place.starts_with(&tree)))
    };
    for command in [
        "git branch -M topic other",
        "git update-ref refs/heads/topic HEAD~1",
        "git worktree remove ../one",
        "git -C ../one commit -am a",
        "cd ../one && git reset --hard",
        "git -c color.ui=false -C ../one reset --hard",
        "git -C ../one branch new",
        "git -C ../one branch -d topic",
        "git -C ../one branch -m new",
        "git -C ../one stash",
        "git -C ../one stash pop",
        "git -C ../one stash drop",
        "git -C ../one tag v1",
        "git -C ../one tag -d v1",
        "git -C ../one clean -fd",
        "git -C ../one format-patch main",
        "git -C ../one format-patch -o patches main",
        "git -C ../one archive -o one.tar HEAD",
        "git -C ../one archive --output=one.tar HEAD",
        "git archive -vo ../one/main.tar HEAD",
    ] {
        assert!(reaches_it(command), "{command}");
    }
    for command in [
        "git branch -D other",
        "git -C ../one status",
        "git -C ../one log",
        "git -C ../one fetch origin",
        "git -c color.ui=false -C ../one log",
        "git -C ../one branch",
        "git -C ../one branch --show-current",
        "git -C ../one branch -vv",
        "git -C ../one branch -a --contains HEAD",
        "git -C ../one stash list",
        "git -C ../one stash show -p",
        "git -C ../one tag",
        "git -C ../one tag -l 'v*'",
        "git -C ../one tag -n",
        "git -C ../one clean -ndx",
        "git -C ../one reset --help",
        "git -C ../one format-patch --stdout main",
        "git -C ../one format-patch -o /elsewhere main",
        "git -C ../one archive HEAD | tar -x -C /elsewhere",
        "git -C ../one archive --format=tar --prefix=one/ HEAD",
        "git -C ../one archive -o /elsewhere/one.tar HEAD",
        "git -C ../one merge-tree --write-tree main topic",
    ] {
        assert!(!reaches_it(command), "{command}");
    }
}
