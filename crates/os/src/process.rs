use serde::{Deserialize, Serialize};

const FIELDS_AFTER_THE_NAME: usize = 3;
const STARTED: usize = 22 - FIELDS_AFTER_THE_NAME;
const INIT: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Process {
    pub pid: u32,
    pub started: i64,
}

impl Process {
    pub fn running(pid: u32) -> Option<Process> {
        let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        Some(Process {
            pid,
            started: parse_started(&String::from_utf8_lossy(&stat))?,
        })
    }

    pub fn parent() -> Option<Process> {
        Some(std::os::unix::process::parent_id())
            .filter(|pid| *pid > INIT)
            .and_then(Process::running)
    }

    pub fn still_runs(&self) -> bool {
        Process::running(self.pid) == Some(*self)
    }
}

fn parse_started(stat: &str) -> Option<i64> {
    let (_, rest) = stat.rsplit_once(')')?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    if matches!(fields.first(), Some(&"Z" | &"X")) {
        return None;
    }
    fields.get(STARTED)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::{Process, parse_started};

    #[test]
    fn a_process_is_told_from_a_later_one_with_its_number() {
        let own = Process::running(std::process::id()).unwrap();
        assert!(own.still_runs());
        let earlier = Process {
            started: own.started - 1,
            ..own
        };
        assert!(!earlier.still_runs());
    }

    #[test]
    fn a_process_that_ended_does_not_run_also_before_it_is_waited_for() {
        let mut child = std::process::Command::new("cat")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let process = Process::running(child.id()).unwrap();
        assert!(process.still_runs());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!process.still_runs());
        let stat = |state: &str| {
            format!("7 (a) b) {state} 1 7 7 0 -1 4 1 0 0 0 1 1 0 0 20 0 1 0 5150 9 9")
        };
        assert_eq!(parse_started(&stat("S")), Some(5150));
        assert_eq!(parse_started(&stat("Z")), None);
        assert_eq!(parse_started("7 (cut"), None);
    }
}
