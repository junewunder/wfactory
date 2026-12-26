#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};

use jobs::{Basis, DEFAULT_MEMORY_SETTLE, Error, Job, Jobs, NoRoom, Policy, Request, TakesSlots};
use os::{HeldFor, JobName, Os, Supervised, Systemd};
use test_services::command_in_world;

use support::{GIB, Machine, Runner, now};

macro_rules! on_every_runner {
    ($($case:ident,)+) => {
        mod systemd {
            $(#[test]
            #[cfg_attr(not(target_os = "linux"), ignore = "starts jobs under systemd")]
            fn $case() {
                super::$case::<os::Systemd>();
            })+
        }

        mod supervised {
            $(#[test]
            fn $case() {
                super::$case::<os::Supervised>();
            })+
        }
    };
}

on_every_runner! {
    a_second_stores_job_waits_for_the_first_stores_settling_promise_on_the_same_machine,
    a_heavy_slot_held_by_one_stores_job_is_full_for_another_store,
    a_job_admitted_in_another_folder_holds_no_slot_and_no_memory_here,
    two_processes_that_launch_at_the_same_moment_are_admitted_one_after_the_other,
}

fn no_room(result: Result<Job, Error>) -> NoRoom {
    match result {
        Err(Error::NoRoom(no_room)) => *no_room,
        other => panic!("admitted, or refused for another reason: {other:?}"),
    }
}

fn one_heavy_slot() -> Policy {
    Policy {
        memory_reserve: 0,
        slots: BTreeMap::from([(String::from("heavy"), 1)]),
        ..Policy::default()
    }
}

fn a_second_stores_job_waits_for_the_first_stores_settling_promise_on_the_same_machine<
    R: Runner,
>() {
    let mut machine = Machine::<R>::with_available(3 * GIB);
    let mut first = machine.store("first");
    let mut second = machine.store("second");
    let sleeper = machine.sleeper(2 * GIB);
    let theirs = machine.launch(&mut first, &sleeper).unwrap();
    test_services::until("what the first job holds to be read", || {
        machine.os.memory_held(&theirs.name).known().is_some()
    });
    let refused = no_room(machine.launch(&mut second, &sleeper));
    let promise = refused
        .room
        .promised
        .iter()
        .find(|promise| promise.name == theirs.name)
        .unwrap_or_else(|| panic!("{} is not among {refused}", theirs.name));
    assert_eq!(promise.needed, 2 * GIB);
    assert_eq!(promise.ours, None);
    assert_eq!(
        promise.expected.basis,
        Basis::Settling {
            until: theirs.launched_at + DEFAULT_MEMORY_SETTLE
        },
        "the running job carries its launch time"
    );
    assert_eq!(
        promise.held_back,
        2 * GIB - promise.held.known().unwrap_or(0)
    );
    Jobs::new(&mut first, &machine.os)
        .stop(theirs.id, "test", "the room is wanted", now())
        .unwrap();
    machine.until_ended(&mut first, &theirs);
    let ours = machine.launch(&mut second, &sleeper).unwrap();
    let room = Jobs::new(&mut second, &machine.os).room(now()).unwrap();
    let promised: Vec<&JobName> = room.promised.iter().map(|promise| &promise.name).collect();
    assert!(promised.contains(&&ours.name), "{promised:?}");
    assert!(!promised.contains(&&theirs.name), "{promised:?}");
}

fn a_heavy_slot_held_by_one_stores_job_is_full_for_another_store<R: Runner>() {
    let mut machine = Machine::<R>::with_available(GIB);
    let mut first = machine.store("first");
    let mut second = machine.store("second");
    let heavy = Request {
        memory_needed: None,
        slots: vec![String::from("heavy")],
        ..machine.sleeper(0)
    };
    let policy = Policy {
        slots: BTreeMap::from([(String::from("heavy"), 1)]),
        ..Policy::default()
    };
    let theirs = Jobs::new(&mut first, &machine.os)
        .with_policy(policy.clone())
        .launch(&heavy, "test", now())
        .unwrap();
    machine.started.push(theirs.name.clone());
    let refused = no_room(
        Jobs::new(&mut second, &machine.os)
            .with_policy(policy)
            .launch(&heavy, "test", now()),
    );
    assert_eq!(
        refused.room.slot("heavy").held_by,
        vec![theirs.name.clone()]
    );
    let said = refused.to_string();
    assert!(said.contains(theirs.name.as_str()), "{said}");
}

fn a_job_admitted_in_another_folder_holds_no_slot_and_no_memory_here<R: Runner>() {
    let mut elsewhere = Machine::<R>::with_available(3 * GIB);
    let mut here = Machine::<R>::with_available(3 * GIB);
    let mut theirs = elsewhere.store("theirs");
    let mut ours = here.store("ours");
    let policy = Policy {
        memory_reserve: 0,
        slots: BTreeMap::from([(String::from("heavy"), 1)]),
        ..Policy::default()
    };
    for (machine, store) in [(&mut elsewhere, &mut theirs), (&mut here, &mut ours)] {
        let heavy = Request {
            slots: vec![String::from("heavy")],
            ..machine.sleeper(2 * GIB)
        };
        let mut jobs = Jobs::new(store, &machine.os).with_policy(policy.clone());
        let job = jobs.launch(&heavy, "test", now()).unwrap();
        machine.started.push(job.name.clone());
        let room = jobs.room(now()).unwrap();
        let promised: Vec<&JobName> = room.promised.iter().map(|promise| &promise.name).collect();
        assert_eq!(promised, [&job.name]);
        assert_eq!(room.slot("heavy").held_by, [job.name]);
    }
}

const LAUNCHES_IN: &str = "WF_TEST_LAUNCHES_IN";
const LAUNCHES_UNDER: &str = "WF_TEST_LAUNCHES_UNDER";
const LAUNCHES_FOR: &str = "WF_TEST_LAUNCHES_FOR";

#[test]
fn a_process_made_only_to_launch_a_job_for_the_test_that_starts_two_of_them() {
    let Some(dir) = std::env::var_os(LAUNCHES_IN).map(PathBuf::from) else {
        return;
    };
    let under = std::env::var(LAUNCHES_UNDER).unwrap();
    let os: Box<dyn Os> = if under == os::JOB_SUPERVISOR {
        Box::new(Supervised::apart_in(&dir))
    } else {
        Box::new(Systemd::apart_in(&dir))
    };
    let factory = std::env::var(LAUNCHES_FOR).unwrap();
    let mut store = support::store_in(&dir, &factory);
    let heavy = Request {
        slots: vec![String::from("heavy")],
        ..support::sleeper_in(&dir, GIB)
    };
    let launched = Jobs::new(&mut store, &*os)
        .with_policy(one_heavy_slot())
        .launch(&heavy, "test", now());
    let (kind, said) = match launched {
        Ok(job) => (ADMITTED, job.name.to_string()),
        Err(error) => (REFUSED, error.to_string()),
    };
    std::fs::write(dir.join(format!("{factory}.{kind}")), said).unwrap();
}

const ADMITTED: &str = "admitted";
const REFUSED: &str = "refused";

fn launches_in_a_process_of_its_own<R: Runner>(machine: &Machine<R>, factory: &str) -> Child {
    let dir = machine.dir.path();
    command_in_world(std::env::args_os().next().unwrap(), dir)
        .args([
            "--exact",
            "a_process_made_only_to_launch_a_job_for_the_test_that_starts_two_of_them",
        ])
        .env(LAUNCHES_IN, dir)
        .env(LAUNCHES_UNDER, machine.os.runner_name())
        .env(LAUNCHES_FOR, factory)
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

#[cfg(target_os = "linux")]
fn has_open(process: &Child, file: &Path) -> bool {
    let open = std::fs::read_dir(format!("/proc/{}/fd", process.id())).unwrap();
    open.filter_map(|fd| std::fs::read_link(fd.ok()?.path()).ok())
        .any(|path| path == file)
}

#[cfg(not(target_os = "linux"))]
fn has_open(process: &Child, file: &Path) -> bool {
    std::process::Command::new("lsof")
        .args(["-a", "-p", &process.id().to_string(), "--"])
        .arg(file)
        .output()
        .unwrap()
        .status
        .success()
}

fn two_processes_that_launch_at_the_same_moment_are_admitted_one_after_the_other<R: Runner>() {
    let mut machine = Machine::<R>::with_available(8 * GIB);
    let lock = machine
        .dir
        .path()
        .canonicalize()
        .unwrap()
        .join("admission.lock");
    let held = machine.os.admission().unwrap();
    let factories = ["one", "other"];
    let mut processes =
        factories.map(|factory| launches_in_a_process_of_its_own(&machine, factory));
    test_services::until("both processes to wait for the admission lock", || {
        processes.iter().all(|process| has_open(process, &lock))
    });
    drop(held);
    for process in &mut processes {
        assert!(process.wait().unwrap().success());
    }
    let said = |kind: &str| -> Vec<String> {
        factories
            .iter()
            .filter_map(|factory| {
                let path = machine.dir.path().join(format!("{factory}.{kind}"));
                std::fs::read_to_string(path).ok()
            })
            .collect()
    };
    let (admitted, refused) = (said(ADMITTED), said(REFUSED));
    machine
        .started
        .extend(admitted.iter().map(|name| JobName::new(name).unwrap()));
    let ([first], [refused]) = (admitted.as_slice(), refused.as_slice()) else {
        panic!("admitted: {admitted:?}, refused: {refused:?}");
    };
    assert!(refused.contains(first), "{refused}");
}

#[test]
fn a_supervised_jobs_record_that_cannot_be_read_refuses_admission_with_its_path() {
    let machine = Machine::<Supervised>::with_available(8 * GIB);
    let folder = machine.dir.path().canonicalize().unwrap();
    let folder = folder.join("supervised-jobs").join("wf-other-1");
    std::fs::create_dir_all(&folder).unwrap();
    let record = folder.join("record.json");
    std::fs::write(&record, "{\"state\":").unwrap();
    let mut store = machine.store("ours");
    let heavy = Request {
        memory_needed: None,
        slots: vec![String::from("heavy")],
        ..machine.sleeper(0)
    };
    let mut jobs = Jobs::new(&mut store, &machine.os).with_policy(one_heavy_slot());
    let refused = no_room(jobs.launch(&heavy, "test", now())).to_string();
    let says = format!("cannot read {}", record.display());
    assert!(refused.contains(&says), "{refused}");
    assert_eq!(machine.os.names("wf-").unwrap().len(), 1);
}

#[test]
fn a_hold_is_counted_once_with_the_jobs_inside_it_which_keep_the_slot_when_it_ends() {
    let mut machine = Machine::<Supervised>::with_available(GIB);
    let mut first = machine.store("first");
    let mut second = machine.store("second");
    let limits = machine.dir.path().join("machine.toml");
    std::fs::write(&limits, "[slots]\nphone = 1\n").unwrap();
    let policy = Policy {
        machine_file: Some(limits),
        ..Policy::default()
    };
    let phone = Request {
        memory_needed: None,
        slots: vec![String::from("phone")],
        ..machine.sleeper(0)
    };
    let held_for = HeldFor {
        pid: 7,
        program: String::from("agent"),
        why: String::from("taps \"Log in\" & waits"),
    };
    let hold = Jobs::new(&mut first, &machine.os)
        .with_policy(policy.clone())
        .taking_slots(TakesSlots::Holding(held_for.clone()))
        .launch(&phone, "test", now())
        .unwrap();
    machine.started.push(hold.name.clone());
    let unnamed = Request {
        slots: Vec::new(),
        ..phone.clone()
    };
    let inside = Jobs::new(&mut first, &machine.os)
        .with_policy(policy.clone())
        .taking_slots(TakesSlots::InsideHold(hold.id))
        .launch(&unnamed, "test", now())
        .unwrap();
    machine.started.push(inside.name.clone());
    let asks = |store: &mut store::Store| {
        no_room(
            Jobs::new(store, &machine.os)
                .with_policy(policy.clone())
                .launch(&phone, "test", now()),
        )
    };
    let refused = asks(&mut second);
    let slot = refused.room.slot("phone");
    assert_eq!(slot.held_by, std::slice::from_ref(&hold.name));
    assert_eq!(slot.holds[0].held_for, held_for);
    assert_eq!(slot.holds[0].inside, std::slice::from_ref(&inside.name));
    assert!(refused.to_string().contains(&held_for.to_string()));

    Jobs::new(&mut first, &machine.os)
        .stop(hold.id, "test", "released", now())
        .unwrap();
    machine.until_ended(&mut first, &hold);
    let slot = asks(&mut second).room.slot("phone");
    assert_eq!((slot.held_by, slot.holds), (vec![inside.name], Vec::new()));
}
