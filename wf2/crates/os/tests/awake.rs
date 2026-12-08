#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;
use std::time::{Duration, Instant};

fn held_for(why: &str) -> bool {
    let listed = Command::new("systemd-inhibit")
        .args(["--list", "--no-pager", "--no-legend"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .any(|line| line.contains(why) && line.contains(os::AWAKE_WHAT))
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test waiting on the real login manager measures its deadline on the clock"
)]
fn becomes(want: bool, why: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if held_for(why) == want {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
fn staying_awake_holds_off_sleep_and_the_lid_until_it_is_dropped() {
    let why = format!("wf test {}", std::process::id());
    let awake = os::stay_awake(&why);
    assert!(awake.holds());
    assert!(becomes(true, &why), "no inhibitor for {why}");
    drop(awake);
    assert!(
        becomes(false, &why),
        "the inhibitor for {why} outlived its holder"
    );
}
