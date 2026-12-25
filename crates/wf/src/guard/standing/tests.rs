use std::path::Path;

use jiff::{SignedDuration, Timestamp};

use super::{Broken, Standings, Tried, broken_lately, file_in, note};
use crate::hook::App;

const GUARD: &str = "no-shred";

fn at(minutes: i64) -> Timestamp {
    Timestamp::UNIX_EPOCH + SignedDuration::from_mins(minutes)
}

fn tried(went: Result<(), &str>) -> Tried {
    Tried {
        guards: vec![(GUARD.to_owned(), went.map_err(str::to_owned))],
        input_of: None,
    }
}

fn breaks(dir: &Path, minute: i64) {
    note(&tried(Err("jammed")), dir, at(minute));
}

fn works(dir: &Path, minute: i64) {
    note(&tried(Ok(())), dir, at(minute));
}

fn is_left_out(dir: &Path, minute: i64) -> bool {
    Standings::read(dir).leaves_out(GUARD, at(minute))
}

fn shown(dir: &Path, minute: i64) -> Option<Broken> {
    broken_lately(dir, at(minute)).unwrap().guards.pop()
}

#[test]
fn five_breaks_in_a_row_leave_a_guard_out_for_ten_minutes_and_one_that_works_starts_the_count_again()
 {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    for minute in 0..4 {
        breaks(dir, minute);
    }
    works(dir, 4);
    for minute in 5..9 {
        breaks(dir, minute);
        assert!(!is_left_out(dir, minute));
    }
    breaks(dir, 9);
    assert!(is_left_out(dir, 9) && is_left_out(dir, 18));
    assert_eq!(shown(dir, 18).unwrap().left_out_until, Some(at(19)));
    assert!(!is_left_out(dir, 19));
    assert_eq!(shown(dir, 19).unwrap().left_out_until, None);
}

#[test]
fn a_guard_tried_again_is_left_out_again_at_one_break_and_stays_when_it_works() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    for _ in 0..5 {
        breaks(dir, 0);
    }
    breaks(dir, 10);
    assert!(is_left_out(dir, 19) && !is_left_out(dir, 20));
    works(dir, 20);
    breaks(dir, 21);
    assert!(!is_left_out(dir, 21));
}

#[test]
fn a_call_that_ends_after_the_guard_was_left_out_neither_brings_it_back_nor_extends_it() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    for _ in 0..5 {
        breaks(dir, 0);
    }
    breaks(dir, 1);
    works(dir, 2);
    assert!(is_left_out(dir, 9) && !is_left_out(dir, 10));
    assert_eq!(shown(dir, 2).unwrap().times, 6);
}

#[test]
fn status_says_how_often_why_and_when_it_last_worked_until_a_day_after_the_last_break() {
    const DAY: i64 = 24 * 60;
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    works(dir, 0);
    assert_eq!(shown(dir, 0), None);
    breaks(dir, 1);
    breaks(dir, 2);
    let broken = shown(dir, 3).unwrap();
    assert_eq!((broken.name.as_str(), broken.times), (GUARD, 2));
    assert_eq!(broken.reason, "jammed");
    assert_eq!(broken.last_worked, None);
    assert_eq!(broken.not_worked_since, Some(at(1)));
    works(dir, 30);
    note(&tried(Err("out of paper")), dir, at(60));
    let broken = shown(dir, 61).unwrap();
    assert_eq!(broken.reason, "out of paper");
    assert_eq!((broken.times, broken.last_worked), (3, Some(at(30))));
    works(dir, 62);
    assert_eq!(shown(dir, DAY + 59).unwrap().times, 1);
    assert_eq!(shown(dir, DAY + 60), None);
    works(dir, DAY + 60);
    assert!(Standings::read(dir).0.guards.is_empty());
}

#[test]
fn a_guard_that_never_works_again_keeps_the_time_it_first_broke_and_is_left_out_across_days() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    for _ in 0..5 {
        breaks(dir, 0);
    }
    let days = 3 * 24 * 60;
    assert_eq!(shown(dir, days), None);
    breaks(dir, days);
    assert!(is_left_out(dir, days + 1));
    let broken = shown(dir, days).unwrap();
    assert_eq!((broken.times, broken.not_worked_since), (1, Some(at(0))));
}

#[test]
fn a_working_guard_is_written_down_only_while_it_has_a_break_on_record_and_once_a_minute() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let nothing_to_learn =
        |went, minute| Standings::read(dir).has_nothing_to_learn_from(&tried(went), at(minute));
    assert!(nothing_to_learn(Ok(()), 0));
    assert!(!nothing_to_learn(Err("jammed"), 0));
    breaks(dir, 0);
    assert!(!nothing_to_learn(Ok(()), 0));
    works(dir, 0);
    assert!(nothing_to_learn(Ok(()), 0) && !nothing_to_learn(Ok(()), 1));
}

#[test]
fn input_is_counted_under_the_app_that_sent_it() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let input_of = |app, went: Result<(), &str>| Tried {
        guards: Vec::new(),
        input_of: Some((app, went.map_err(str::to_owned))),
    };
    for _ in 0..7 {
        note(&input_of(App::Codex, Err("no command")), dir, at(0));
    }
    note(&input_of(App::Codex, Ok(())), dir, at(5));
    note(&input_of(App::Gemini, Ok(())), dir, at(5));
    let lately = broken_lately(dir, at(6)).unwrap();
    assert!(lately.guards.is_empty());
    let [codex] = lately.inputs.as_slice() else {
        panic!("{lately:?}");
    };
    assert_eq!((codex.name.as_str(), codex.times), ("codex", 7));
    assert_eq!(codex.last_worked, Some(at(5)));
}

#[test]
fn a_record_that_cannot_be_read_leaves_no_guard_out_and_is_written_anew() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let file = file_in(dir);
    std::fs::create_dir_all(&file.dir).unwrap();
    std::fs::write(&file.file, "{").unwrap();
    assert!(!is_left_out(dir, 0));
    broken_lately(dir, at(0)).unwrap_err();
    breaks(dir, 0);
    assert_eq!(shown(dir, 0).unwrap().times, 1);
}
