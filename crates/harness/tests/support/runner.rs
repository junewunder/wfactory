use std::fs::File;
use std::io::{Read, Seek};
use std::process::{Child, Command, ExitStatus, Output};
use std::time::Duration;

use serde_json::Value;

use super::{COMMAND_TIME_LIMIT, succeeds};

const LOOKS_AGAIN_AFTER: Duration = Duration::from_millis(50);

pub struct Runner {
    child: Child,
    stdout: File,
    stderr: File,
}

pub struct GroupEndsWithTheTest(String);

impl Drop for GroupEndsWithTheTest {
    fn drop(&mut self) {
        let _ = Command::new("kill").args(["-9", "--", &self.0]).output();
    }
}

fn written_to(mut file: &File) -> Vec<u8> {
    let mut written = Vec::new();
    file.rewind().unwrap();
    file.read_to_end(&mut written).unwrap();
    written
}

impl Runner {
    pub fn starts(mut command: Command) -> Runner {
        let [stdout, stderr] = [(); 2].map(|()| tempfile::tempfile().unwrap());
        let child = command
            .stdout(stdout.try_clone().unwrap())
            .stderr(stderr.try_clone().unwrap())
            .spawn()
            .unwrap();
        Runner {
            child,
            stdout,
            stderr,
        }
    }

    pub fn wait_until(&mut self, what: &str, holds: impl Fn() -> bool) {
        let waited = looks_until(holds, || self.child.try_wait().unwrap(), std::thread::sleep);
        match waited {
            Waited::Held => {}
            Waited::EndedFirst(status) => panic!(
                "never {what}: the process waited on ended first, {status}\n{}",
                String::from_utf8_lossy(&written_to(&self.stderr))
            ),
            Waited::TooLong => panic!("never {what} within {COMMAND_TIME_LIMIT:?}"),
        }
    }

    pub fn pid(&self) -> String {
        let timeout = self.child.id();
        let children = format!("/proc/{timeout}/task/{timeout}/children");
        let children = std::fs::read_to_string(children).unwrap();
        children.trim().to_owned()
    }

    fn is_sent(&self, signal: &str, whom: &str) {
        succeeds({
            let mut kill = Command::new("kill");
            kill.args([signal, "--", whom]);
            kill
        });
    }

    fn dies_by_killing(mut self, whom: &str) {
        self.is_sent("-9", whom);
        self.child.wait().unwrap();
    }

    fn output(mut self) -> Output {
        Output {
            status: self.child.wait().unwrap(),
            stdout: written_to(&self.stdout),
            stderr: written_to(&self.stderr),
        }
    }

    fn succeeds(self) -> Output {
        let output = self.output();
        assert!(output.status.success(), "{output:?}");
        output
    }

    pub fn ends(self) {
        self.succeeds();
    }

    pub fn answers(self) -> Value {
        serde_json::from_slice(&self.succeeds().stdout).unwrap()
    }

    pub fn ends_when_told_to_stop(self) -> Output {
        self.is_sent("-TERM", &self.child.id().to_string());
        self.output()
    }

    pub fn dies_alone(self) {
        let pid = self.pid();
        self.dies_by_killing(&pid);
    }

    pub fn dies_with_its_lane(self) {
        let group = self.group();
        self.dies_by_killing(&group);
    }

    pub fn its_group_ends_with_the_test(&self) -> GroupEndsWithTheTest {
        GroupEndsWithTheTest(self.group())
    }

    fn group(&self) -> String {
        format!("-{}", self.child.id())
    }
}

#[derive(Debug, PartialEq)]
pub enum Waited {
    Held,
    EndedFirst(ExitStatus),
    TooLong,
}

pub fn looks_until(
    holds: impl Fn() -> bool,
    mut ended: impl FnMut() -> Option<ExitStatus>,
    mut pause: impl FnMut(Duration),
) -> Waited {
    let mut paused = Duration::ZERO;
    loop {
        let ended = ended();
        if holds() {
            return Waited::Held;
        }
        if let Some(status) = ended {
            return Waited::EndedFirst(status);
        }
        if paused >= COMMAND_TIME_LIMIT {
            return Waited::TooLong;
        }
        pause(LOOKS_AGAIN_AFTER);
        paused += LOOKS_AGAIN_AFTER;
    }
}
