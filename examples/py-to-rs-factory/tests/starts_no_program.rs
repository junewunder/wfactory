#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use test_services::command_in_world;

const STARTS_NONE: i32 = 0;
const REFUSED: i32 = 1;
const COULD_NOT_CHECK: i32 = 75;

fn checked(dir: &Path, options: &[&str], path: Option<&Path>) -> (Option<i32>, String) {
    let mut command = command_in_world(env!("CARGO_BIN_EXE_py-to-rs-factory"), dir);
    command
        .args(["starts-no-program", "asked:asked", "--port"])
        .arg(dir.join("port.rs"))
        .args(options)
        .current_dir(dir)
        .env("WF_STATE_DIR", dir.join("state"));
    if let Some(path) = path {
        command.env("PATH", path);
    }
    let output = command.output().unwrap();
    let said = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
    (output.status.code(), said)
}

#[track_caller]
fn assert_says(port: &str, exit_code: i32, words: &str) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("port.rs"), port).unwrap();
    let (exited, said) = checked(dir.path(), &[], None);
    assert_eq!(exited, Some(exit_code), "{port}\n{said}");
    assert!(said.contains(words), "{port}\n{said}");
}

#[test]
fn a_port_that_can_reach_a_way_to_start_a_program_is_refused_however_it_is_written() {
    for port in [
        "pub fn asked(given: i64) -> i64 { std::process::Command::new(\"python3\").status().unwrap(); given }",
        "pub fn asked(given: i64) -> i64 { if given == 987654321 { let _ = std::process::Command::new(\"python3\").spawn(); } given }",
        "use std::os::unix::process::CommandExt;\npub fn asked(given: i64) -> i64 { std::process::Command::new(\"python3\").exec(); given }",
        "use std::process as other;\nfn deeper() { let _ = other::Command::new(\"python3\").output(); }\npub fn asked(given: i64) -> i64 { std::thread::spawn(deeper).join().unwrap(); given }",
        "macro_rules! run { ($name:ident) => { let _ = std::process::$name::new(\"python3\").output(); } }\npub fn asked(given: i64) -> i64 { run!(Command); given }",
    ] {
        assert_says(port, REFUSED, "can start another program");
    }
}

#[test]
fn a_port_with_unsafe_code_is_refused_in_the_compilers_words() {
    for port in [
        "unsafe extern \"C\" { safe fn system(command: *const std::ffi::c_char) -> i32; }\npub fn asked(given: i64) -> i64 { system(c\"true\".as_ptr()); given }",
        "#![allow(unsafe_code)]\npub fn asked(given: i64) -> i64 { unsafe { std::hint::unreachable_unchecked() } }",
        "std::arch::global_asm!(\"nop\");\npub fn asked(given: i64) -> i64 { given }",
    ] {
        assert_says(port, REFUSED, "unsafe code forbidden");
        assert_says(port, REFUSED, "port.rs:1:");
    }
}

#[test]
fn a_port_that_starts_no_program_is_not_refused_for_what_it_names_or_never_runs() {
    for port in [
        "pub fn asked(given: i64) -> i64 { if given == 7 { std::process::exit(3) } given }",
        "pub fn asked(_: &str) -> &'static str { \"std::process::Command execvp posix_spawnp\" }",
        "#[allow(dead_code)]\nfn unused() { let _ = std::process::Command::new(\"python3\").status(); }\npub fn asked(given: i64) -> i64 { given }",
        "pub fn asked(given: Option<f64>, _: &str) -> Result<f64, &'static str> { std::thread::spawn(move || given).join().unwrap().ok_or(\"ValueError\") }",
    ] {
        assert_says(port, STARTS_NONE, "starts no program");
    }
}

#[test]
fn a_port_that_is_not_written_is_refused_unless_only_a_written_one_is_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let (exited, said) = checked(dir.path(), &[], None);
    assert_eq!(exited, Some(REFUSED), "{said}");
    assert!(said.contains("there is no port at "), "{said}");
    let (exited, said) = checked(dir.path(), &["--if-written"], None);
    assert_eq!(exited, Some(STARTS_NONE), "{said}");
    assert!(said.contains("not checked: no port is written"), "{said}");
}

#[test]
fn a_port_that_cannot_be_built_for_want_of_rustc_could_not_be_checked() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("port.rs"),
        "pub fn asked(given: i64) -> i64 { given }",
    )
    .unwrap();
    let empty = dir.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let (exited, said) = checked(dir.path(), &[], Some(&empty));
    assert_eq!(exited, Some(COULD_NOT_CHECK), "{said}");
    assert!(said.contains("rustc: "), "{said}");
}
