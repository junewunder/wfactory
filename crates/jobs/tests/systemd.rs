#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jobs::Request;
use os::Systemd;

use support::{GIB, Machine};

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
