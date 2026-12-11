use std::process::{Child, Command, Stdio};

pub const AWAKE_WHO: &str = "wfactory";
pub const AWAKE_WHAT: &str = "sleep:idle:handle-lid-switch";

#[derive(Debug)]
pub struct Awake {
    held: Option<Child>,
}

impl Awake {
    pub fn holds(&self) -> bool {
        self.held.is_some()
    }
}

pub fn stay_awake(why: &str) -> Awake {
    let held = Command::new("systemd-inhibit")
        .args([
            "--no-ask-password",
            &format!("--what={AWAKE_WHAT}"),
            &format!("--who={AWAKE_WHO}"),
            &format!("--why={why}"),
            "--mode=block",
            "tail",
            &format!("--pid={}", std::process::id()),
            "-f",
            "/dev/null",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok();
    Awake { held }
}

impl Drop for Awake {
    fn drop(&mut self) {
        if let Some(child) = &mut self.held {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
