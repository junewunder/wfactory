#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::Timestamp;
use os::{
    Admission, Curve, EarlierPeak, JobName, JobSpec, Memory, Os, Promised, Reserved, Systemd,
    WithFiles,
};

struct Machine {
    dir: tempfile::TempDir,
}

impl Machine {
    fn new() -> Machine {
        Machine {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn lock(&self) -> PathBuf {
        self.dir.path().join("admission.lock")
    }

    fn reservations(&self) -> PathBuf {
        self.dir.path().join("admission.reserved")
    }

    fn admission_at_once(&self) -> Admission {
        Admission::take(&self.lock(), Duration::ZERO).unwrap()
    }

    fn reserved(&self) -> Result<Vec<Reserved>, os::Unreachable> {
        Systemd::new()
            .admitting_apart_in(self.dir.path())
            .reserved()
    }
}

fn spec() -> JobSpec {
    JobSpec {
        slot_use: Default::default(),
        name: JobName::new("wf-0a1b2c3d-1").unwrap(),
        command: vec![String::from("true")],
        dir: PathBuf::from("/"),
        env: BTreeMap::new(),
        output: PathBuf::from("/dev/null"),
        memory_max: None,
        memory_needed: Some(123),
        memory_earlier_peak: Some(EarlierPeak {
            bytes: 77,
            counts_files: false,
        }),
        memory_earlier_curve: Curve::parse("0:77,3:20,9:0"),
        cpu_weight: None,
        launched_at: Timestamp::from_second(1_800_000_000).unwrap(),
        until_stopped: false,
        keeps_awake: false,
        slots: vec![String::from("heavy"), String::from("gpu")],
        stop_timeout: Duration::from_secs(1),
        time_limit: None,
        sandbox: None,
    }
}

fn files_in(dir: &Path) -> usize {
    std::fs::read_dir(dir).unwrap().count()
}

#[test]
fn a_reservation_made_under_the_lock_is_read_back_whole_after_it_and_is_gone_once_dropped() {
    let machine = Machine::new();
    assert_eq!(machine.reserved(), Ok(Vec::new()));
    let admission = machine.admission_at_once();
    let kept = admission.reserve(&spec()).unwrap();
    drop(admission);
    drop(machine.admission_at_once());
    assert_eq!(
        machine.reserved(),
        Ok(vec![Reserved {
            promised: Promised {
                slot_use: Default::default(),
                name: spec().name,
                started: false,
                memory_needed: Some(123),
                slots: spec().slots,
                held: Memory::Known { bytes: 0 },
                held_unread: None,
                peak: None,
                with_files: WithFiles {
                    in_use: Memory::Known { bytes: 0 },
                    peak: None,
                },
                earlier_peak: Some(EarlierPeak {
                    bytes: 77,
                    counts_files: false
                }),
                earlier_curve: spec().memory_earlier_curve,
                launched_at: Some(spec().launched_at),
            },
            at: spec().launched_at,
            launcher_gone: false,
        }])
    );
    assert_eq!(Machine::new().reserved(), Ok(Vec::new()));
    drop(kept);
    assert_eq!(machine.reserved(), Ok(Vec::new()));
    assert_eq!(files_in(&machine.reservations()), 0);
}

#[test]
fn a_reservation_no_process_holds_says_its_launcher_is_gone_until_an_admission_clears_it() {
    let machine = Machine::new();
    let _held = machine.admission_at_once().reserve(&spec()).unwrap();
    let in_place = machine.reservations().join(spec().name.as_str());
    let unlocked = machine.dir.path().join("unlocked");
    std::fs::copy(&in_place, &unlocked).unwrap();
    std::fs::rename(&unlocked, &in_place).unwrap();
    assert!(machine.reserved().unwrap()[0].launcher_gone);
    let admission = machine.admission_at_once();
    admission.clear(&spec().name).unwrap();
    assert_eq!(machine.reserved(), Ok(Vec::new()));
    admission.clear(&spec().name).unwrap();
}

#[test]
fn a_reservation_that_names_no_need_is_an_error_that_names_its_file() {
    let machine = Machine::new();
    std::fs::create_dir(machine.reservations()).unwrap();
    let path = machine.reservations().join("wf-0a1b2c3d-1");
    std::fs::write(&path, "WF_RESERVED_AT=1\n").unwrap();
    let why = machine.reserved().unwrap_err().why;
    assert!(why.contains(&path.display().to_string()), "{why}");
    assert!(why.contains("remove it"), "{why}");
}
