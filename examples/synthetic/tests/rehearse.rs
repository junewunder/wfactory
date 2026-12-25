#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use synthetic::CHECK;
use synthetic_factory::{Asked, Rehearsal, Workload};
use test_services::{command_in_world, until};

const FACTORY: &str = env!("CARGO_BIN_EXE_synthetic-factory");
const PATIENCE: Duration = Duration::from_secs(120);
const LONGER_THAN_ANY_TEST: Duration = Duration::from_secs(3600);

fn asked(session_time: Duration, time_limit: Duration) -> Asked {
    Asked {
        workload: Workload {
            seed: 584,
            changes: 4,
            session_time,
            gate_time: Duration::ZERO,
        },
        lanes: 2,
        time_limit,
    }
}

fn names(bytes: &[u8], dir: &Path) -> bool {
    let dir = dir.as_os_str().as_encoded_bytes();
    bytes.windows(dir.len()).any(|window| window == dir)
}

fn processes_naming(dir: &Path) -> Vec<String> {
    let own = std::process::id().to_string();
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc").unwrap() {
        let at = entry.unwrap().path();
        let pid = at.file_name().unwrap().to_string_lossy().into_owned();
        if pid == own || !pid.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let read = |file: &str| std::fs::read(at.join(file)).unwrap_or_default();
        let command = read("cmdline");
        if names(&command, dir) || names(&read("environ"), dir) {
            let command = String::from_utf8_lossy(&command).replace('\0', " ");
            found.push(format!("{pid}: {command}"));
        }
    }
    found
}

fn service_files_naming(dir: &Path) -> Vec<PathBuf> {
    let services = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).join("systemd/user");
    let Ok(entries) = std::fs::read_dir(services) else {
        return Vec::new();
    };
    entries
        .map(|entry| entry.unwrap().path())
        .filter(|path| std::fs::read(path).is_ok_and(|text| names(&text, dir)))
        .collect()
}

fn assert_nothing_is_left_of(dir: &Path) {
    assert_eq!(processes_naming(dir), Vec::<String>::new());
    assert_eq!(service_files_naming(dir), Vec::<PathBuf>::new());
}

fn a_session_works_in(dir: &Path) -> bool {
    processes_naming(dir)
        .iter()
        .any(|process| process.contains("apply-change"))
}

fn path_without_gh(links: &Path) -> OsString {
    let path = std::env::var_os("PATH").unwrap();
    let dirs: Vec<PathBuf> = std::env::split_paths(&path)
        .enumerate()
        .map(|(nth, dir)| {
            if !dir.join("gh").exists() {
                return dir;
            }
            let linked = links.join(nth.to_string());
            std::fs::create_dir_all(&linked).unwrap();
            for entry in std::fs::read_dir(&dir).unwrap() {
                let entry = entry.unwrap();
                if entry.file_name() != "gh" {
                    std::os::unix::fs::symlink(entry.path(), linked.join(entry.file_name()))
                        .unwrap();
                }
            }
            linked
        })
        .collect();
    std::env::join_paths(dirs).unwrap()
}

fn on_path(program: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join(program))
        .find(|at| at.is_file())
        .unwrap()
}

fn path_with(bin: &Path, program: &str, script: &str) -> OsString {
    std::fs::create_dir(bin).unwrap();
    os::write_program(bin.join(program), script).unwrap();
    let path = std::env::var_os("PATH").unwrap();
    std::env::join_paths(std::iter::once(bin.to_owned()).chain(std::env::split_paths(&path)))
        .unwrap()
}

struct FetchMeetsAnAddedTree {
    marks: PathBuf,
}

impl FetchMeetsAnAddedTree {
    fn on_the_path(around: &Path, path: &OsStr) -> (FetchMeetsAnAddedTree, OsString) {
        let marks = around.join("marks");
        std::fs::create_dir(&marks).unwrap();
        let script = format!(
            r#"#!/bin/sh
marks='{marks}'
pushed="$marks/pushed" syncs="$marks/syncs" half="$marks/half" met="$marks/met"
in_a_unit_tree() {{ case "$PWD" in */work/unit-*) ;; *) false ;; esac; }}
case "$1 $2" in
"fetch -q")
    if in_a_unit_tree; then
        if [ -e "$pushed" ]; then touch "$syncs"; {waits_for_half}; fi
    elif ! mkdir "$marks/first" 2>/dev/null && mkdir "$marks/held" 2>/dev/null; then
        {waits_for_syncs}
    fi
    said=$('{git}' "$@" 2>&1) && exit
    ended=$?
    echo "$said" >&2
    [ ! -e "$half" ] || echo "$said" >>"$met"
    exit "$ended" ;;
"push -q")
    '{git}' "$@" || exit
    ! in_a_unit_tree || touch "$pushed" ;;
"worktree add")
    if [ -e "$syncs" ] && [ ! -e "$half" ]; then
        record="$('{git}' rev-parse --absolute-git-dir)/worktrees/$(basename "$4")"
        mkdir -p "$record"
        echo initializing >"$record/locked"
        echo "$4/.git" >"$record/gitdir"
        : >"$record/commondir"
        touch "$half"
        {waits_for_met}
        rm -r "$record"
    fi
    exec '{git}' "$@" ;;
*) exec '{git}' "$@" ;;
esac
"#,
            marks = marks.display(),
            git = on_path("git").display(),
            waits_for_half =
                test_services::wait_in_sh!(until r#"[ -e "$half" ]"#, "a half-made work tree"),
            waits_for_syncs = test_services::wait_in_sh!(until r#"[ -e "$syncs" ]"#, "the first change to fetch before its merge"),
            waits_for_met = test_services::wait_in_sh!(until r#"[ -e "$met" ]"#, "a fetch to meet the half-made work tree"),
        );
        let bin = around.join("bin");
        std::fs::create_dir(&bin).unwrap();
        os::write_program(bin.join("git"), script).unwrap();
        let path =
            std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(path))).unwrap();
        (FetchMeetsAnAddedTree { marks }, path)
    }

    fn what_git_said(&self) -> String {
        std::fs::read_to_string(self.marks.join("met")).unwrap_or_default()
    }
}

fn until_nothing_is_left_of(temporary: &Path) {
    until("the directories are gone", || {
        std::fs::read_dir(temporary).unwrap().count() == 0
    });
    until("the processes are gone", || {
        processes_naming(temporary).is_empty()
    });
    assert_nothing_is_left_of(temporary);
}

#[test]
fn two_lanes_each_take_units_and_every_change_is_on_a_default_branch_that_passes() {
    let asked = asked(Duration::from_secs(1), PATIENCE);
    let script = asked.workload.script();
    let mut rehearsal = Rehearsal::start(Path::new(FACTORY), asked).unwrap();
    let root = rehearsal.root().to_owned();
    rehearsal.wait_until_settled_or_out_of_time().unwrap();
    let report = rehearsal.report().unwrap();

    assert_eq!(report.landed.len(), 4, "{report}");
    assert!(report.gate_runs >= 4, "{report}");
    assert_eq!(report.red, None);

    let recorded = rusqlite::Connection::open(rehearsal.state_dir().join("state.db")).unwrap();
    let took_a_unit: BTreeSet<String> = recorded
        .prepare("SELECT actor FROM transition WHERE machine = 'unit' AND event = 'claim'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        took_a_unit,
        ["lane-1", "lane-2"].map(String::from).into(),
        "{report}"
    );
    drop(recorded);

    let around = tempfile::tempdir().unwrap();
    let cloned = Command::new("git")
        .args(["clone", "-q"])
        .arg(rehearsal.remote())
        .arg("ended")
        .current_dir(around.path())
        .output()
        .unwrap();
    assert!(cloned.status.success(), "{cloned:?}");
    let tree = around.path().join("ended");
    for change in script.changes() {
        assert!(change.is_held_by(&tree).unwrap(), "{change:?}");
    }
    let checked = command_in_world(CHECK[0], around.path())
        .args(&CHECK[1..])
        .current_dir(&tree)
        .output()
        .unwrap();
    assert!(checked.status.success(), "{checked:?}");

    rehearsal.stop().unwrap();
    assert!(!root.exists());
    assert_nothing_is_left_of(&root);
}

#[test]
fn the_command_lands_four_changes_without_gh_and_leaves_nothing() {
    let around = tempfile::tempdir().unwrap();
    let temporary = around.path().join("tmp");
    std::fs::create_dir(&temporary).unwrap();
    let (order, path) = FetchMeetsAnAddedTree::on_the_path(
        around.path(),
        &path_without_gh(&around.path().join("links")),
    );
    let ran = command_in_world(FACTORY, around.path())
        .args([
            "rehearse",
            "--seed",
            "584",
            "--lanes",
            "2",
            "--changes",
            "4",
        ])
        .args(["--session-time", "0s", "--gate-time", "0s"])
        .current_dir(around.path())
        .env("TMPDIR", &temporary)
        .env("PATH", path)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&ran.stdout);
    assert!(ran.status.success(), "{ran:?}");
    let met = order.what_git_said();
    assert!(
        met.contains("/commondir: "),
        "no fetch met the work tree another lane was adding: {met}"
    );
    assert!(said.starts_with("4 landed\n"), "{said}");
    assert!(said.contains("\n0 stuck\n"), "{said}");
    assert!(
        said.ends_with("The default branch passes its check\n"),
        "{said}"
    );
    assert_eq!(std::fs::read_dir(&temporary).unwrap().count(), 0);
    assert!(!around.path().join(".wf").exists());
    assert_nothing_is_left_of(&temporary);
}

#[test]
fn a_rehearsal_out_of_time_says_what_is_unfinished_and_stops_the_sessions_at_work() {
    let asked = asked(LONGER_THAN_ANY_TEST, Duration::from_millis(1));
    let mut rehearsal = Rehearsal::start(Path::new(FACTORY), asked).unwrap();
    let root = rehearsal.root().to_owned();
    until("a session works", || a_session_works_in(&root));
    rehearsal.wait_until_settled_or_out_of_time().unwrap();
    let report = rehearsal.report().unwrap();
    assert_eq!(report.unfinished.len(), 4, "{report}");
    rehearsal.stop().unwrap();
    assert!(!root.exists());
    assert_nothing_is_left_of(&root);
}

#[test]
fn a_killed_rehearsal_is_cleaned_up_after() {
    let around = tempfile::tempdir().unwrap();
    let temporary = around.path().join("tmp");
    std::fs::create_dir(&temporary).unwrap();
    let mut command = command_in_world(FACTORY, around.path())
        .args(["rehearse", "--session-time", "1h", "--time-limit", "1h"])
        .current_dir(around.path())
        .env("TMPDIR", &temporary)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    until("a session works", || a_session_works_in(&temporary));
    command.kill().unwrap();
    command.wait().unwrap();
    until_nothing_is_left_of(&temporary);
}

#[test]
fn a_rehearsal_killed_while_its_lanes_are_being_started_is_cleaned_up_once_they_are() {
    let around = tempfile::tempdir().unwrap();
    let temporary = around.path().join("tmp");
    std::fs::create_dir(&temporary).unwrap();
    let [starting, killed, calls] =
        ["starting", "killed", "calls"].map(|name| around.path().join(name));
    let long_enough_for_a_cleanup_that_does_not_wait = 1;
    let script = format!(
        r#"#!/bin/sh
case "$*" in *" enable "*)
    touch '{starting}'
    killed='{killed}'
    {waits}
    sleep {long_enough_for_a_cleanup_that_does_not_wait}
esac
echo "$*" >>'{calls}'
exec '{systemctl}' "$@"
"#,
        starting = starting.display(),
        killed = killed.display(),
        waits =
            test_services::wait_in_sh!(until r#"[ -e "$killed" ]"#, "the rehearsal to be killed"),
        calls = calls.display(),
        systemctl = on_path("systemctl").display(),
    );
    let mut command = command_in_world(FACTORY, around.path())
        .args(["rehearse", "--session-time", "1h", "--time-limit", "1h"])
        .current_dir(around.path())
        .env("TMPDIR", &temporary)
        .env(
            "PATH",
            path_with(&around.path().join("bin"), "systemctl", &script),
        )
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    until("the lanes are being started", || starting.exists());
    command.kill().unwrap();
    command.wait().unwrap();
    std::fs::write(&killed, "").unwrap();
    until_nothing_is_left_of(&temporary);

    let calls = std::fs::read_to_string(&calls).unwrap();
    let first = |verb: &str| {
        calls.lines().position(|call| {
            call.contains("wf-keeper-") && call.split(' ').any(|word| word == verb)
        })
    };
    let (started, stopped) = (first("restart"), first("stop"));
    assert!(started.is_some() && started < stopped, "{calls}");
}

#[test]
fn every_change_reported_as_landed_is_in_the_tree_that_was_checked() {
    let around = tempfile::tempdir().unwrap();
    let temporary = around.path().join("tmp");
    std::fs::create_dir(&temporary).unwrap();
    let held = around.path().join("held");
    let script = format!(
        r#"#!/bin/sh
case "$*" in "clone -q "*/landed) ;; *) exec '{git}' "$@" ;; esac
'{git}' "$@" || exit
merged() {{ '{git}' -C "$1" rev-list --count --merges --first-parent main; }}
merged "$4" >'{held}'
{waits}
"#,
        git = on_path("git").display(),
        held = held.display(),
        waits = test_services::wait_in_sh!(until r#"[ "$(merged "$3")" -ge 2 ]"#, "the second change to be merged"),
    );
    let ran = command_in_world(FACTORY, around.path())
        .args(["rehearse", "--lanes", "1", "--changes", "2"])
        .args(["--time-limit", "1ms"])
        .current_dir(around.path())
        .env("TMPDIR", &temporary)
        .env(
            "PATH",
            path_with(&around.path().join("bin"), "git", &script),
        )
        .output()
        .unwrap();
    assert!(ran.status.success(), "{ran:?}");
    let said = String::from_utf8_lossy(&ran.stdout);
    let landed: u32 = said.split(' ').next().unwrap().parse().unwrap();
    let held: u32 = std::fs::read_to_string(&held)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(landed <= held, "the checked tree holds {held}: {said}");
}
