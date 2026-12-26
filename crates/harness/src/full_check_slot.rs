use std::collections::BTreeMap;
use std::path::Path;

use jobs::{Job, Jobs, Policy, Request};
use os::{End, How, Memory, Observed};
use test_services::Scripted;
use wf::{RunCheck, Timestamp};

use crate::issue_work::{gate, post_status};
use crate::red_base::RedBase;
use crate::{
    FULL_CHECK_SLOT, acceptance, cargo_jobs, check, chosen_tests, owner_checks, runs_new_tests,
    stack_gate, stack_quick_check, trial,
};

struct Machine {
    dir: tempfile::TempDir,
    os: Scripted,
    store: store::Store,
}

impl Machine {
    fn with_limits(limits: &str) -> wf::anyhow::Result<Machine> {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("machine.toml"), limits)?;
        let os = Scripted::new();
        os.set_available(Memory::Known { bytes: 64 << 30 });
        os.on_start(|_| {
            vec![Observed::Running {
                pid: 7,
                memory_in_use: None,
            }]
        });
        let store = store::Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1))?;
        Ok(Machine { dir, os, store })
    }

    fn starts(&mut self, check: &RunCheck) -> Result<Job, jobs::Error> {
        let at: &Path = self.dir.path();
        let request = Request {
            merge_check: false,
            sandbox: None,
            command: check.command.clone(),
            dir: at.to_path_buf(),
            env: BTreeMap::new(),
            output_dir: at.to_path_buf(),
            memory_max: check.memory_max,
            memory_needed: check.memory_needed,
            slots: check.slots.clone(),
            stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
            time_limit: Some(check.time_limit),
            tag: None,
        };
        Jobs::new(&mut self.store, &self.os)
            .with_policy(Policy {
                machine_file: Some(at.join("machine.toml")),
                ..Policy::default()
            })
            .launch(&request, "lane", Timestamp::UNIX_EPOCH)
    }

    fn ends(&self, job: &Job) {
        self.os.set(
            &job.name,
            Observed::Ended(End {
                how: How::Exited { code: 0 },
                ended_at: None,
                memory_peak: None,
                cpu_ns: None,
                timed_out: false,
                asleep: None,
            }),
        );
    }
}

#[test]
fn with_room_for_one_a_second_lanes_check_waits_for_the_first_and_the_stack_landers_does_not()
-> wf::anyhow::Result<()> {
    let mut machine = Machine::with_limits(&format!("[slots]\n{FULL_CHECK_SLOT} = 1\n"))?;
    let lanes = gate(&RedBase::Strict);
    let first = machine.starts(&lanes)?;
    let refused = machine.starts(&lanes).map_err(|why| why.to_string());
    let full = format!(
        "the slot {FULL_CHECK_SLOT} is full: 1 of 1 taken, by {}",
        first.name
    );
    assert!(
        matches!(&refused, Err(why) if why.contains(&full)),
        "{refused:?}"
    );
    machine.starts(&stack_gate())?;
    machine.ends(&first);
    machine.starts(&lanes)?;
    Ok(())
}

#[test]
fn with_no_capacity_set_the_lanes_checks_overlap() -> wf::anyhow::Result<()> {
    let mut machine = Machine::with_limits("")?;
    for _ in 0..4 {
        machine.starts(&gate(&RedBase::Strict))?;
    }
    Ok(())
}

#[test]
fn only_the_full_check_takes_its_slot() {
    assert_eq!(check().slots, [FULL_CHECK_SLOT]);
    let others = [
        stack_gate(),
        chosen_tests::but_tests(),
        stack_quick_check(),
        owner_checks::lint(),
        owner_checks::tests_of_a_package(),
        post_status("fork/repo", "passed"),
        acceptance::check_running(Vec::new()),
        trial::case_gate(Vec::new()),
    ]
    .map(|check| (check.name, check.slots))
    .into_iter()
    .chain([runs_new_tests()].map(|run| (run.name, run.slots)))
    .chain(cargo_jobs().into_iter().map(|job| (job.name, job.slots)));
    for (name, slots) in others {
        assert!(
            slots.is_empty(),
            "Give {name} slots: Vec::new(), or it waits behind the lanes' full checks: {slots:?}"
        );
    }
}
