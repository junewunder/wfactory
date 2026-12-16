use std::io::{self, BufRead, BufReader};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};

use crate::DEFAULT_LIMIT;

pub const AWAKE_WHO: &str = "wfactory";
pub const AWAKE_WHAT: &str = "sleep:idle:handle-lid-switch";

pub const SLEEP_TARGET: &str = "sleep.target";

#[derive(Debug)]
pub enum Awake {
    Held(Child),
    CannotSleep,
}

pub fn sleep_is_masked() -> io::Result<bool> {
    let enabled = Command::new("systemctl")
        .env("LC_ALL", "C")
        .args(["is-enabled", SLEEP_TARGET])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|error| io::Error::other(format!("cannot run systemctl is-enabled: {error}")))?;
    Ok(String::from_utf8_lossy(&enabled.stdout).trim() == "masked")
}

pub fn stay_awake(why: &str) -> io::Result<Awake> {
    if sleep_is_masked()? {
        return Ok(Awake::CannotSleep);
    }
    let (answer, reply) = UnixStream::pair()?;
    answer.set_read_timeout(Some(DEFAULT_LIMIT))?;
    let child = Command::new("systemd-inhibit")
        .env("LC_ALL", "C")
        .env("SYSTEMD_LOG_LEVEL", "err")
        .env("SYSTEMD_LOG_TARGET", "console")
        .args([
            "--no-ask-password",
            &format!("--what={AWAKE_WHAT}"),
            &format!("--who={AWAKE_WHO}"),
            &format!("--why={why}"),
            "--mode=block",
            "sh",
            "-c",
            "echo held >&2; read -r line || :",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(OwnedFd::from(reply))
        .spawn()
        .map_err(|error| io::Error::other(format!("cannot start systemd-inhibit: {error}")))?;
    let awake = Awake::Held(child);
    let mut line = String::new();
    BufReader::new(answer)
        .read_line(&mut line)
        .map_err(|error| {
            io::Error::other(format!(
                "no answer from systemd-inhibit within {DEFAULT_LIMIT:?}: {error}"
            ))
        })?;
    match line.trim() {
        "held" => Ok(awake),
        "" => Err(io::Error::other(
            "systemd-inhibit ended without taking the inhibitor",
        )),
        reason if reason.starts_with("Failed to inhibit: Access denied") => {
            Err(io::Error::other(format!(
                "the login manager refused to keep the machine awake. Log in at the desktop before starting wf or ask an administrator to let this account block sleep, idle and lid handling without a desktop login. {reason}"
            )))
        }
        reason => Err(io::Error::other(format!("systemd-inhibit: {reason}"))),
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        if let Awake::Held(child) = self {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
