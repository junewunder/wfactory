#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jobs::Request;
use os::{Observed, Os, Systemd};
use test_services::command_in_world;

use support::{GIB, Machine, until_there};

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "starts jobs under systemd")]
fn only_a_program_that_was_never_found_or_executed_is_named_missing() {
    let mut machine = Machine::<Systemd>::with_available(64 * GIB);
    let mut store = machine.store("missing");
    let dir = machine.dir.path().to_path_buf();
    let write = |name: &str, text: &str, mode: u32| {
        let path = dir.join(name);
        os::write_program_with_mode(&path, text, mode).unwrap();
        path.display().to_string()
    };
    let not_executable = write("not-executable", "#!/bin/sh\n", 0o644);
    let no_interpreter = write("no-interpreter", "#!/no/such/interpreter\n", 0o755);
    let exits_127 = write("exits-127", "#!/bin/sh\nexit 127\n", 0o755);
    let exits_203 = write("exits-203", "#!/bin/sh\necho ran\nexit 203\n", 0o755);
    let gone = dir.join("gone").display().to_string();
    for (program, missing) in [
        (String::from("wf-no-such-program"), true),
        (gone, true),
        (not_executable, true),
        (no_interpreter, true),
        (exits_127, false),
        (exits_203, false),
    ] {
        let request = Request {
            command: vec![program.clone()],
            memory_needed: None,
            ..machine.sleeper(0)
        };
        let job = machine.launch(&mut store, &request).unwrap();
        machine.until_ended(&mut store, &job);
        let ended = jobs::load_job(store.sql().unwrap(), job.id).unwrap();
        assert_eq!(
            jobs::program_missing(store.sql().unwrap(), &ended).unwrap(),
            missing.then_some(program),
            "{:?}",
            ended.ending
        );
    }
}

const MOVES_TO_A_SERVICE_INSIDE_ITS_OWN: &str = r#"
inside=/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup)/app.slice/$1.service
mkdir -p "$inside"
sh -c 'echo $$ > "$1/cgroup.procs" && echo $$ > inside.partial && mv inside.partial inside && exec sleep 60' sh "$inside" &
wait
"#;

struct UnrelatedService {
    unit: String,
    dir: tempfile::TempDir,
}

impl UnrelatedService {
    fn with_a_group_named_as(service: &str) -> UnrelatedService {
        let unrelated = UnrelatedService {
            unit: format!("sample-agent-{}.service", std::process::id()),
            dir: tempfile::tempdir().unwrap(),
        };
        let script = MOVES_TO_A_SERVICE_INSIDE_ITS_OWN.replace('$', "$$");
        let ran = command_in_world("systemd-run", unrelated.dir.path())
            .args(["--user", "--quiet", "--collect", "--slice=app.slice"])
            .args(["-p", "Delegate=yes", "-p", "RuntimeMaxSec=60"])
            .args(["--unit", &unrelated.unit, "--working-directory"])
            .arg(unrelated.dir.path())
            .args(["sh", "-c", &script, "sh", service])
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
        unrelated
    }

    fn process_in_the_group(&self) -> u32 {
        let inside = until_there(&self.dir.path().join("inside"));
        inside.trim().parse().unwrap()
    }
}

impl Drop for UnrelatedService {
    fn drop(&mut self) {
        let _ = command_in_world("systemctl", self.dir.path())
            .args(["--user", "stop", &self.unit])
            .output();
    }
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "starts jobs under systemd")]
fn a_service_inside_a_job_is_in_that_job_and_a_group_named_as_the_job_outside_it_is_in_none() {
    let mut machine = Machine::<Systemd>::with_available(64 * GIB);
    let mut store = machine.store("nested");
    let keeper = "wf-keeper-12345678";
    let request = Request {
        command: ["sh", "-c", MOVES_TO_A_SERVICE_INSIDE_ITS_OWN, "sh", keeper]
            .map(String::from)
            .to_vec(),
        memory_needed: None,
        ..machine.sleeper(0)
    };
    let job = machine.launch(&mut store, &request).unwrap();
    let inside = until_there(&machine.dir.path().join("inside"));
    let inside: u32 = inside.trim().parse().unwrap();
    let Observed::Running { pid: outer, .. } = machine.os.observe(&job.name) else {
        panic!("{} does not run", job.name);
    };
    for (process, service) in [(outer, job.name.as_str()), (inside, keeper)] {
        assert_eq!(
            jobs::job_of_process_under_any_runner(process),
            Some(job.name.clone()),
            "{service} runs in the room of the job"
        );
        let found = jobs::service_of_process_under_any_runner(process).map(String::from);
        assert_eq!(
            found.as_deref(),
            Some(service),
            "the killing guard spares a service by its own name, whatever job it runs in"
        );
    }
    let unrelated = UnrelatedService::with_a_group_named_as(job.name.as_str());
    let outside = unrelated.process_in_the_group();
    assert_eq!(
        jobs::service_of_process_under_any_runner(outside).as_ref(),
        Some(&job.name),
        "the group {outside} runs in has the name of the job"
    );
    assert_eq!(
        jobs::job_of_process_under_any_runner(outside),
        None,
        "{outside} runs in {}, so the room of {} is not its own",
        unrelated.unit,
        job.name
    );
}
