#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::process::Command;
use std::time::{Duration, Instant};

const WHAT: &str = "sleep:idle:handle-lid-switch";

fn held_for(why: &str) -> bool {
    let listed = Command::new("systemd-inhibit")
        .args(["--list", "--no-pager", "--no-legend"])
        .output()
        .unwrap();
    assert!(
        listed.status.success(),
        "cannot list inhibitors: {listed:?}"
    );
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .any(|line| line.contains(why) && line.contains(WHAT) && line.trim_end().ends_with("block"))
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

fn check_refusal(why: &str, error: std::io::Error) {
    let probe = Command::new("systemd-inhibit")
        .env("LC_ALL", "C")
        .env("SYSTEMD_LOG_LEVEL", "err")
        .env("SYSTEMD_LOG_TARGET", "console")
        .args([
            "--no-ask-password",
            &format!("--what={WHAT}"),
            "--who=wfactory",
            &format!("--why={why}"),
            "--mode=block",
            "true",
        ])
        .output()
        .unwrap();
    let reason = String::from_utf8_lossy(&probe.stderr);
    assert!(
        !probe.status.success()
            && reason.starts_with("Failed to inhibit: Access denied")
            && error.to_string().contains(reason.trim()),
        "wf must take the inhibitor or report the login manager's refusal: {error}, probe: {probe:?}"
    );
    assert!(!held_for(why), "unexpected inhibitor for {why}");
    let notice = format!(
        "Checked refusal only. Sleep and lid protection until drop was not tested: {error}\n"
    );
    std::io::stderr().write_all(notice.as_bytes()).unwrap();
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "asks systemd to keep the machine awake"
)]
fn staying_awake_holds_off_sleep_and_the_lid_until_it_is_dropped() {
    let why = format!("wf test {} awake", std::process::id());
    let masked = os::sleep_is_masked().unwrap();
    let awake = match os::stay_awake(&why) {
        Ok(os::Awake::CannotSleep) => {
            assert!(
                masked,
                "stay_awake skipped the inhibitor on a machine whose {} is not masked",
                os::SLEEP_TARGET
            );
            assert!(!held_for(&why), "unexpected inhibitor for {why}");
            return;
        }
        Ok(awake) => awake,
        Err(error) => {
            assert!(
                !masked,
                "stay_awake asked for an inhibitor on a machine whose {} is masked: {error}",
                os::SLEEP_TARGET
            );
            check_refusal(&why, error);
            return;
        }
    };
    assert!(
        !masked,
        "stay_awake held an inhibitor on a machine whose {} is masked",
        os::SLEEP_TARGET
    );
    assert!(becomes(true, &why), "no inhibitor for {why}");
    drop(awake);
    assert!(
        becomes(false, &why),
        "the inhibitor for {why} outlived its holder"
    );
}
