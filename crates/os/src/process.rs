use serde::{Deserialize, Serialize};

const FIELDS_AFTER_THE_NAME: usize = 3;
const STARTED: usize = 22 - FIELDS_AFTER_THE_NAME;
const PARENT: usize = 4 - FIELDS_AFTER_THE_NAME;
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

    pub fn nearest_ancestor_named(program: &str) -> Option<Process> {
        Process::nearest_ancestor(|name, _| name == program)
    }

    pub fn nearest_ancestor(is_it: impl Fn(&str, u32) -> bool) -> Option<Process> {
        let mut pid = std::os::unix::process::parent_id();
        while pid > INIT {
            let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
            let (name, parent) = parse_name_and_parent(&String::from_utf8_lossy(&stat))?;
            if is_it(&name, pid) {
                return Process::running(pid);
            }
            pid = parent;
        }
        None
    }

    pub fn ancestors(&self) -> Vec<Process> {
        let mut ancestors = Vec::new();
        let mut pid = self.pid;
        while let Some(parent) = parent_of(pid).filter(|parent| *parent > INIT) {
            ancestors.extend(Process::running(parent));
            pid = parent;
        }
        ancestors
    }

    pub fn began_with_variable(&self, name: &str) -> bool {
        let began_with = std::fs::read(format!("/proc/{}/environ", self.pid)).unwrap_or_default();
        self.still_runs() && sets(&began_with, name)
    }

    pub fn still_runs(&self) -> bool {
        Process::running(self.pid) == Some(*self)
    }
}

fn sets(environment: &[u8], name: &str) -> bool {
    environment
        .split(|byte| *byte == 0)
        .filter_map(|set| set.strip_prefix(name.as_bytes())?.strip_prefix(b"="))
        .any(|value| !value.trim_ascii().is_empty())
}

fn parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    parse_name_and_parent(&String::from_utf8_lossy(&stat)).map(|(_, parent)| parent)
}

fn parse_name_and_parent(stat: &str) -> Option<(String, u32)> {
    let (before, rest) = stat.rsplit_once(')')?;
    let (_, name) = before.split_once('(')?;
    let parent = rest.split_whitespace().nth(PARENT)?.parse().ok()?;
    Some((name.to_owned(), parent))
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
    use super::{Process, parse_name_and_parent, parse_started};

    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "reads processes from /proc")]
    fn the_ancestors_of_a_process_are_named_nearest_first_and_leave_itself_out() {
        let own = Process::running(std::process::id()).unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let ancestors = Process::running(child.id()).unwrap().ancestors();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(ancestors.first(), Some(&own));
        assert_eq!(ancestors[1..], own.ancestors());
    }

    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "reads processes from /proc")]
    fn a_process_keeps_the_variables_it_began_with_whatever_it_gives_to_those_it_starts() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .env("MADE_UP_AGENT", "1")
            .env("MADE_UP_EMPTY", "")
            .spawn()
            .unwrap();
        let process = Process::running(child.id()).unwrap();
        let began_with = ["MADE_UP_AGENT", "MADE_UP_EMPTY", "MADE_UP"]
            .map(|name| process.began_with_variable(name));
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(began_with, [true, false, false]);
    }

    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "reads processes from /proc")]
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
    #[cfg_attr(not(target_os = "linux"), ignore = "reads processes from /proc")]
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
        assert_eq!(
            parse_name_and_parent(&stat("S")),
            Some((String::from("a) b"), 1))
        );
        assert_eq!(parse_name_and_parent("7 (cut"), None);
    }

    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "reads processes from /proc")]
    fn an_ancestor_is_found_by_its_programs_name_and_a_stranger_is_not() {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        let (_, parent) = parse_name_and_parent(&stat).unwrap();
        let of_parent = std::fs::read_to_string(format!("/proc/{parent}/stat")).unwrap();
        let (name, _) = parse_name_and_parent(&of_parent).unwrap();
        assert_eq!(
            Process::nearest_ancestor_named(&name),
            Process::running(parent)
        );
        assert_eq!(Process::nearest_ancestor_named("no such program"), None);
    }
}
