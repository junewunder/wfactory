#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use mining::{
    FEWEST_SESSIONS_FOR_ANY_GROUP, FEWEST_SESSIONS_OF_A_GROUP, ReadTogether, StateLog,
    read_together,
};
use serde_json::{Value, json};

type ToolCall = (&'static str, Value);

const POPULAR: &str = "docs/everyone.md";
const TRIO: [&str; 3] = ["src/a.rs", "src/b.rs", "src/c.rs"];

fn bash(command: &str) -> ToolCall {
    ("Bash", json!({"command": command}))
}

fn read(path: &str) -> ToolCall {
    ("Read", json!({"file_path": path}))
}

fn write(path: &str) -> ToolCall {
    ("Write", json!({"file_path": path, "content": "x"}))
}

fn tree(session: usize) -> String {
    format!("/w/t{session}")
}

fn found_in(sessions: &[Vec<ToolCall>]) -> ReadTogether {
    let state = tempfile::tempdir().unwrap();
    wf::add_unit(state.path(), "one", "", "fix").unwrap();
    let (layer, guard) = logdb::open(
        &wf::log_path(state.path()),
        String::from("fixture"),
        |error| panic!("{error}"),
    )
    .unwrap();
    test_log::captured_by(layer, || {
        for (nth, calls) in sessions.iter().enumerate() {
            let transcript: Vec<String> = calls
                .iter()
                .map(|(tool, input)| {
                    json!({"type": "assistant", "message": {"content": [
                        {"type": "tool_use", "name": tool, "input": input}
                    ]}})
                    .to_string()
                })
                .collect();
            let job = i64::try_from(nth).unwrap() + 10;
            lane::log_session_ended(&lane::SessionEnded {
                unit: tracker::UnitId(1),
                attempt: u32::try_from(job).unwrap(),
                effect: job,
                job: jobs::JobId(job),
                workspace: Path::new(&tree(nth)),
                submit_command: &["/opt/toy", "submit"].map(String::from),
                said: &lane::Said::Silent,
                transcript: &lane::parse_stream_json(&transcript.join("\n")),
            });
        }
    });
    drop(guard);
    let log = StateLog::open(state.path()).unwrap();
    read_together(&log.calls(None, &[]).unwrap())
}

fn sessions(all: usize, calls_of: impl Fn(usize) -> Vec<ToolCall>) -> Vec<Vec<ToolCall>> {
    (0..all)
        .map(|nth| {
            let mut calls = vec![read(&format!("{}/only/{nth}.rs", tree(nth)))];
            calls.extend(calls_of(nth));
            calls
        })
        .collect()
}

fn paths(found: &ReadTogether) -> Vec<Vec<&str>> {
    found
        .groups
        .iter()
        .map(|group| group.files.iter().map(|file| file.path.as_str()).collect())
        .collect()
}

#[test]
fn a_trio_read_by_six_of_thirty_comes_first_and_the_file_everyone_reads_is_in_no_group() {
    let often = "src/often.rs";
    let found = found_in(&sessions(30, |nth| {
        let mut calls = Vec::new();
        if nth != 29 {
            calls.push(bash(&format!("cat {POPULAR}")));
        }
        if nth % 2 == 1 {
            calls.push(read(often));
        }
        if nth < 6 {
            calls.extend(TRIO.map(read));
        }
        calls
    }));
    assert_eq!(paths(&found), [TRIO.to_vec()], "{found:#?}");
    let trio = &found.groups[0];
    assert_eq!(
        (trio.sessions, trio.calls_before_first_edit),
        (6, 18),
        "{trio:#?}"
    );
    assert_eq!(found.groups_mostly_in_one_above, 0);
}

#[test]
fn a_group_gives_the_share_of_each_files_readers_and_the_calls_before_the_first_edit() {
    let found = found_in(&sessions(30, |nth| match nth {
        0 => vec![
            bash("cat src/a.rs src/b.rs"),
            write("new.rs"),
            read(TRIO[2]),
        ],
        1..=5 => TRIO.map(read).to_vec(),
        6 | 7 => vec![read(TRIO[0])],
        _ => Vec::new(),
    }));
    assert_eq!(paths(&found), [TRIO.to_vec()], "{found:#?}");
    let group = &found.groups[0];
    let shares: Vec<(usize, f64)> = group
        .files
        .iter()
        .map(|file| (file.sessions, file.share_that_read_the_group))
        .collect();
    assert_eq!(shares, [(8, 0.75), (6, 1.0), (6, 1.0)]);
    assert_eq!(group.calls_before_first_edit, 16);
    assert_eq!(group.median_calls_before_first_edit, 3.0);
    let of_each: Vec<usize> = group
        .read_in
        .iter()
        .map(|read| read.calls_before_first_edit)
        .collect();
    assert_eq!(of_each, [1, 3, 3, 3, 3, 3]);
    let said = found.human();
    for line in [
        "3 files read together in 6 sessions, where separate counts explain 1.6",
        "  src/a.rs: 75% of the 8 sessions that read it read the whole group",
        "  one (unit 1), attempt 10, job 10: 1 call before the first edit",
        "  and 1 more, which --json lists",
    ] {
        assert!(said.lines().any(|said| said == line), "{line}\n{said}");
    }
}

#[test]
fn a_file_read_in_a_few_of_a_pairs_sessions_does_not_take_the_place_of_the_pair() {
    let found = found_in(&sessions(60, |nth| {
        let mut calls = Vec::new();
        if nth < 20 {
            calls.extend([read(TRIO[0]), read(TRIO[1])]);
        }
        if nth < 6 {
            calls.push(read(TRIO[2]));
        }
        calls
    }));
    assert_eq!(paths(&found), [TRIO[..2].to_vec()], "{found:#?}");
    assert_eq!(found.groups[0].sessions, 20);
    assert_eq!(found.groups_mostly_in_one_above, 1);
}

#[test]
fn a_file_read_again_in_a_session_counts_that_session_once() {
    let twice = found_in(&sessions(30, |nth| match nth {
        0..=3 => [TRIO, TRIO].concat().into_iter().map(read).collect(),
        _ => Vec::new(),
    }));
    const { assert!(4 < FEWEST_SESSIONS_OF_A_GROUP) };
    assert!(twice.groups.is_empty(), "{twice:#?}");
    let again = found_in(&sessions(30, |nth| match nth {
        0..=5 => [TRIO, TRIO].concat().into_iter().map(read).collect(),
        _ => Vec::new(),
    }));
    let read_by: Vec<usize> = again.groups[0].files.iter().map(|f| f.sessions).collect();
    assert_eq!(read_by, [6, 6, 6]);
}

#[test]
fn a_file_the_session_wrote_before_it_read_it_is_left_out_and_one_it_read_first_is_not() {
    let reading_c = |calls: Vec<ToolCall>| {
        let found = found_in(&sessions(30, |nth| match nth {
            0..=5 => [vec![read(TRIO[0]), read(TRIO[1])], calls.clone()].concat(),
            _ => Vec::new(),
        }));
        assert_eq!(found.groups.len(), 1, "{found:#?}");
        found.groups[0].files.len() == 3
    };
    for wrote_first in [
        vec![write("src/c.rs"), read("src/c.rs")],
        vec![bash("echo x > src/c.rs"), bash("cat src/c.rs")],
        vec![bash("echo x > src/c.rs && cat src/c.rs")],
        vec![bash("cd src && echo x > c.rs"), read("src/c.rs")],
    ] {
        assert!(!reading_c(wrote_first.clone()), "{wrote_first:?}");
    }
    for read_first in [
        vec![read("src/c.rs"), write("src/c.rs"), read("src/c.rs")],
        vec![bash("cat src/c.rs; echo x > src/c.rs; cat src/c.rs")],
        vec![write("src/other.rs"), read("src/c.rs")],
    ] {
        assert!(reading_c(read_first.clone()), "{read_first:?}");
    }
}

#[test]
fn a_file_is_the_same_in_every_work_tree_however_it_is_named() {
    let found = found_in(&sessions(30, |nth| {
        let named = |path: &str| match nth {
            0 | 1 => read(&format!("{}/{path}", tree(nth))),
            2 => bash(&format!("cat ./{path}")),
            3 => bash(&format!("cd src && head -n 5 ../{path}")),
            4 => bash(&format!("sed -n 1,5p {}/{path}", tree(nth))),
            _ => read(path),
        };
        match nth {
            0..=5 => TRIO.map(named).to_vec(),
            _ => Vec::new(),
        }
    }));
    assert_eq!(paths(&found), [TRIO.to_vec()], "{found:#?}");
    assert_eq!(found.groups[0].sessions, 6);
}

#[test]
fn files_gathered_for_the_unit_and_words_only_the_shell_can_fill_in_are_no_files_of_a_group() {
    let found = found_in(&sessions(30, |nth| match nth {
        0..=5 => vec![
            read(&format!("{}/issue.json", lane::GATHERED_DIR)),
            bash("cat src/*.rs \"$UNKNOWN/x\" < /dev/null"),
            read(TRIO[0]),
            read(TRIO[1]),
        ],
        _ => Vec::new(),
    }));
    assert_eq!(paths(&found), [TRIO[..2].to_vec()], "{found:#?}");
}

#[test]
fn too_few_sessions_for_any_group_are_said_apart_from_no_group_among_enough() {
    let said = |all: usize| {
        let found = found_in(&sessions(all, |_| TRIO.map(read).to_vec()));
        assert!(found.groups.is_empty(), "{found:#?}");
        found.human()
    };
    let too_few = "too few sessions for any group: it takes at least 10 that read a file";
    let none = "no files were read together clearly more often than their separate counts explain";
    let few = said(FEWEST_SESSIONS_FOR_ANY_GROUP - 1);
    assert!(few.contains(too_few) && !few.contains(none), "{few}");
    let enough = said(FEWEST_SESSIONS_FOR_ANY_GROUP);
    assert!(
        enough.contains(none) && !enough.contains(too_few),
        "{enough}"
    );
    assert!(found_in(&[]).human().contains(too_few));
}
