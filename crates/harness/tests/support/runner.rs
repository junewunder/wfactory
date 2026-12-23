use std::process::{Child, Command, Stdio};
use std::time::Duration;

use super::succeeds;

pub struct Runner {
    child: Child,
}

impl Runner {
    pub fn starts(mut command: Command) -> Runner {
        let child = command
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Runner { child }
    }

    pub fn pid(&self) -> String {
        let timeout = self.child.id();
        let children = format!("/proc/{timeout}/task/{timeout}/children");
        let children = std::fs::read_to_string(children).unwrap();
        children.trim().to_owned()
    }

    pub fn dies_by_killing(mut self, whom: &str) {
        succeeds({
            let mut kill = Command::new("kill");
            kill.args(["-9", "--", whom]);
            kill
        });
        self.child.wait().unwrap();
    }

    pub fn ends(mut self) {
        let ended = self.child.wait().unwrap();
        assert!(ended.success(), "{ended}");
    }

    pub fn dies_alone(self) {
        let pid = self.pid();
        self.dies_by_killing(&pid);
    }

    pub fn dies_with_its_lane(self) {
        let group = format!("-{}", self.child.id());
        self.dies_by_killing(&group);
    }
}

pub fn wait_until(what: &str, holds: impl Fn() -> bool) {
    for _ in 0..1200 {
        if holds() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("never {what}");
}
