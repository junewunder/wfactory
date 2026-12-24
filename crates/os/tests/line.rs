#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::time::Duration;

use jiff::Timestamp;
use os::{Admission, EarlierPeak, InLine, JobName, MemoryHeld, Os, SaidInLine, Systemd, Ticket};

struct Machine {
    dir: tempfile::TempDir,
}

impl Machine {
    fn new() -> Machine {
        Machine {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn places(&self) -> PathBuf {
        self.dir.path().join("admission.line")
    }

    fn admission(&self) -> Admission {
        Admission::take(&self.dir.path().join("admission.lock"), Duration::ZERO).unwrap()
    }

    fn line(&self) -> Vec<InLine> {
        Systemd::new()
            .admitting_apart_in(self.dir.path())
            .line()
            .unwrap()
    }
}

fn heard_at(second: i64) -> Ticket {
    Ticket {
        wait: JobName::new("7-1800000000000-0").unwrap(),
        asker: Some(String::from("wf-0a1b2c3d-t1.a1.s2")),
        merge_check: true,
        asked_at: Timestamp::from_second(1_800_000_000).unwrap(),
        heard_at: Timestamp::from_second(1_800_000_000 + second).unwrap(),
        resting: false,
        slots: vec![String::from("heavy")],
        memory_needed: Some(123),
        memory_earlier_peak: Some(EarlierPeak {
            bytes: 77,
            counts_files: false,
        }),
        memory_reserve: 9,
        disk_refuses: false,
        memory_held: Some(MemoryHeld {
            since: Timestamp::from_second(1_800_000_001).unwrap(),
            factory: String::from("wf-0a1b2c3d-"),
            command: vec![String::from("cargo"), String::from("check")],
            dir: PathBuf::from("/work"),
        }),
        said: Some(SaidInLine {
            factory: String::from("wf-0a1b2c3d-"),
            pid: 7,
            argv: String::from(r#"["cargo", "check"]"#),
            dir: String::from("/work"),
            tag: Some(String::from("t1.a1.s2")),
            since: Timestamp::from_second(1_800_000_000).unwrap(),
            why: String::from("no room: the slot heavy is full"),
        }),
    }
}

fn waiting(ticket: Ticket) -> Vec<InLine> {
    vec![InLine {
        ticket,
        process_gone: false,
    }]
}

#[test]
fn a_place_in_line_is_read_back_whole_as_last_heard_and_is_gone_once_dropped() {
    let machine = Machine::new();
    assert!(machine.line().is_empty());
    let mut place = machine.admission().join_line(&heard_at(0)).unwrap();
    assert_eq!(machine.line(), waiting(heard_at(0)));
    machine
        .admission()
        .hear_place(&mut place, &heard_at(15))
        .unwrap();
    assert_eq!(machine.line(), waiting(heard_at(15)));
    drop(place);
    assert!(machine.line().is_empty());
    assert_eq!(std::fs::read_dir(machine.places()).unwrap().count(), 0);
}

#[test]
fn a_place_left_to_rest_outlives_its_wait_until_an_admission_ends_it() {
    let machine = Machine::new();
    let place = machine.admission().join_line(&heard_at(0)).unwrap();
    let resting = Ticket {
        resting: true,
        ..heard_at(5)
    };
    place.rest(&resting).unwrap();
    let line = machine.line();
    assert_eq!(line[0].ticket, resting);
    assert!(line[0].process_gone);
    machine.admission().end_place(&resting.wait).unwrap();
    assert!(machine.line().is_empty());
}

#[test]
fn a_place_this_wf_cannot_read_holds_nobody_back() {
    let machine = Machine::new();
    let _place = machine.admission().join_line(&heard_at(0)).unwrap();
    std::fs::write(machine.places().join("8-1-0"), "of a newer wf").unwrap();
    assert_eq!(machine.line(), waiting(heard_at(0)));
}

#[test]
fn a_place_shows_what_its_command_said_to_its_own_factory_only() {
    let own = heard_at(0).unnamed_unless_of("wf-0a1b2c3d-");
    assert_eq!(own, heard_at(0));
    assert_eq!(heard_at(0).unnamed_unless_of("wf-other-").said, None);
}
