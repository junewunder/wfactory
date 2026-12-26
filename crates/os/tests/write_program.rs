#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::Path;
use std::process::Output;

use test_services::{command_in_world, write_cp_of_a_mac};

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

#[test]
fn a_program_is_replaced_while_an_earlier_one_there_still_runs() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("tool");
    os::write_program(&program, std::fs::read("/bin/sleep").unwrap()).unwrap();
    let mut runs = command_in_world(&program, dir.path())
        .arg("60")
        .spawn()
        .unwrap();
    let replaced = os::write_program(&program, "#!/bin/sh\necho hi\n");
    runs.kill().unwrap();
    runs.wait().unwrap();
    replaced.unwrap();
    let ran = command_in_world(&program, dir.path()).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&ran.stdout), "hi\n");
}

const PROGRAM_ENV: &str = "OS_TEST_PROGRAM";
const WRITES: &str = "the_program_named_in_the_environment_is_written";

#[test]
#[ignore = "run in a child process by the tests that put a cp of their own first on the PATH"]
fn the_program_named_in_the_environment_is_written() {
    let program = std::env::var_os(PROGRAM_ENV).unwrap();
    if let Err(error) = os::write_program(program, "#!/bin/sh\necho hi\n") {
        panic!("{error}");
    }
}

fn written_with_the_cp_in(bin: &Path, program: &Path) -> Output {
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    command_in_world(os::executable().unwrap(), bin)
        .args(["--exact", WRITES, "--ignored", "--nocapture"])
        .env("PATH", path)
        .env(PROGRAM_ENV, program)
        .output()
        .unwrap()
}

#[test]
fn a_program_is_written_into_a_new_folder_by_the_cp_of_a_mac() {
    let dir = tempfile::tempdir().unwrap();
    write_cp_of_a_mac(dir.path()).unwrap();
    let program = dir.path().join("not/there/yet/tool");
    let written = written_with_the_cp_in(dir.path(), &program);
    assert!(written.status.success(), "{written:?}");
    let ran = command_in_world(&program, dir.path()).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&ran.stdout), "hi\n");
}

#[test]
fn a_cp_that_fails_is_an_error_with_the_path_and_its_words() {
    let dir = tempfile::tempdir().unwrap();
    os::write_program(
        dir.path().join("cp"),
        "#!/bin/sh\necho 'no room on the disk' >&2\nexit 71\n",
    )
    .unwrap();
    let program = dir.path().join("tool");
    let refused = written_with_the_cp_in(dir.path(), &program);
    assert!(!refused.status.success(), "{refused:?}");
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(
        said.contains(&format!(
            "cp could not write the program {}: no room on the disk",
            program.display()
        )),
        "{said}"
    );
}

#[test]
fn a_folder_that_cannot_be_made_is_an_error_with_the_path_of_the_program() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("file"), "").unwrap();
    let program = dir.path().join("file/below/tool");
    let refused = os::write_program(&program, "").unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::NotADirectory);
    assert!(
        refused.to_string().contains(&program.display().to_string()),
        "{refused}"
    );
}
