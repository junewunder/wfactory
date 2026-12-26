#![allow(clippy::unwrap_used)]

use std::os::unix::process::ExitStatusExt;
use std::process::Command;
use std::time::Duration;

const KILLED: i32 = 9;

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds the processes it started in /proc"
)]
fn a_child_killed_for_the_thread_that_waits_on_it_still_tells_that_thread_how_it_ended() {
    let mut child = Command::new("sleep").arg("60").spawn().unwrap();
    os::start_nothing_more_and_kill_descendants_for_those_who_wait_on_them(Duration::from_millis(
        50,
    ));
    assert_eq!(child.wait().unwrap().signal(), Some(KILLED));
}
