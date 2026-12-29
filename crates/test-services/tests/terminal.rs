#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs::File;
use std::process::Command;

use rustix::io::{FdFlags, fcntl_getfd};
use rustix::process::{getpid, getsid, setsid};
use test_services::{Terminal, in_a_terminal};

const LEADS_A_SESSION: &str = "WF_TEST_LEADS_A_SESSION";
const THIS: &str = "a_test_that_leads_a_session_outlives_the_terminals_it_opens";
const CONTROLLING_TERMINAL: &str = "/dev/tty";

#[test]
fn keep_both_sides_of_a_terminal_out_of_child_processes() {
    let terminal = Terminal::open().unwrap();
    for flags in [
        fcntl_getfd(&terminal.person).unwrap(),
        fcntl_getfd(terminal.screen().unwrap()).unwrap(),
    ] {
        assert!(
            flags.contains(FdFlags::CLOEXEC),
            "set close-on-exec when opening a terminal"
        );
    }
}

#[test]
fn a_test_that_leads_a_session_outlives_the_terminals_it_opens() {
    if std::env::var_os(LEADS_A_SESSION).is_none() {
        let ran = Command::new(os::executable().unwrap())
            .args(["--exact", THIS])
            .env(LEADS_A_SESSION, "yes")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ran.stdout);
        assert!(
            ran.status.success() && said.contains("1 passed"),
            "open both sides of a terminal with NOCTTY, or closing it hangs up the test: {ran:?}"
        );
        return;
    }
    setsid().unwrap();
    assert_eq!(getsid(None).unwrap(), getpid());

    let terminal = Terminal::open().unwrap();
    let screen = terminal.screen().unwrap();
    let controlling = File::open(CONTROLLING_TERMINAL);
    assert!(controlling.is_err(), "{controlling:?}");
    drop(screen);
    drop(terminal);

    let mut reads_a_line = Command::new("sh");
    reads_a_line.args([
        "-c",
        "test -t 0 && test -t 1 && test -t 2 && read -r line && echo \"heard $line\"; exit 3",
    ]);
    let ran = in_a_terminal(reads_a_line, "yes").unwrap();
    assert_eq!(ran.code, Some(3), "{}", ran.shown);
    assert!(ran.shown.contains("heard yes\n"), "{}", ran.shown);
}
