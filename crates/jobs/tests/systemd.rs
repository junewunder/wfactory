#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jobs::Request;
use os::{Observed, Os, Systemd};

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

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "starts jobs under systemd")]
fn a_process_of_a_service_inside_a_job_is_in_that_job_and_its_service_is_the_inner_one() {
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
}
