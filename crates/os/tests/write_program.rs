#![allow(clippy::unwrap_used, clippy::panic)]

use test_services::command_in_world;

#[test]
fn a_program_written_while_other_threads_spawn_always_runs() {
    let dir = tempfile::tempdir().unwrap();
    let busy: usize = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|worker| {
                let dir = dir.path();
                scope.spawn(move || {
                    (0..150)
                        .filter(|round| {
                            let program = dir.join(format!("p{worker}-{round}"));
                            os::write_program(&program, "#!/bin/sh\nexit 0\n").unwrap();
                            match command_in_world(&program, dir).status() {
                                Ok(status) => {
                                    assert!(status.success());
                                    false
                                }
                                Err(error) if error.raw_os_error() == Some(26) => true,
                                Err(error) => panic!("{error}"),
                            }
                        })
                        .count()
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .sum()
    });
    assert_eq!(busy, 0, "runs refused with Text file busy");
}

#[test]
fn a_program_written_is_runnable_by_its_owner_and_holds_its_contents() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("tool");
    os::write_program(&program, "#!/bin/sh\necho hi\n").unwrap();
    assert_eq!(
        std::fs::read_to_string(&program).unwrap(),
        "#!/bin/sh\necho hi\n"
    );
    assert_eq!(
        program.metadata().unwrap().permissions().mode() & 0o777,
        0o755
    );
    os::write_program(&program, "#!/bin/sh\necho again\n").unwrap();
    let output = command_in_world(&program, dir.path()).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "again\n");
}
