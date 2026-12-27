use std::io::{Error, ErrorKind};
use std::path::Path;

use jiff::Timestamp;
use rustix::io::Errno;
use rustix::param::{clock_ticks_per_second, page_size};
use serde::{Deserialize, Serialize};

use crate::{ListedProcess, ProcessesUnread, StartedProcess};

const PROC: &str = "/proc";
const FIELDS_AFTER_THE_NAME: usize = 3;
const STARTED: usize = 22 - FIELDS_AFTER_THE_NAME;
const PARENT: usize = 4 - FIELDS_AFTER_THE_NAME;
const GROUP: usize = 5 - FIELDS_AFTER_THE_NAME;
const RESIDENT_PAGES: usize = 24 - FIELDS_AFTER_THE_NAME;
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

fn name_and_fields(stat: &str) -> Option<(&str, Vec<&str>)> {
    let (before, rest) = stat.rsplit_once(')')?;
    let (_, name) = before.split_once('(')?;
    Some((
        name,
        rest.split_ascii_whitespace()
            .take(RESIDENT_PAGES + 1)
            .collect(),
    ))
}

fn parse_name_and_parent(stat: &str) -> Option<(String, u32)> {
    let (name, fields) = name_and_fields(stat)?;
    Some((name.to_owned(), fields.get(PARENT)?.parse().ok()?))
}

fn ended(fields: &[&str]) -> bool {
    matches!(fields.first(), Some(&"Z" | &"X" | &"x"))
}

fn parse_started(stat: &str) -> Option<i64> {
    let (_, fields) = name_and_fields(stat)?;
    if ended(&fields) {
        return None;
    }
    fields.get(STARTED)?.parse().ok()
}

fn unread(path: &Path, error: Error) -> ProcessesUnread {
    ProcessesUnread {
        why: format!("cannot read {}: {error}", path.display()),
    }
}

fn boot_time() -> Result<u64, ProcessesUnread> {
    let path = Path::new("/proc/stat");
    let stat = std::fs::read_to_string(path).map_err(|error| unread(path, error))?;
    stat.lines()
        .find_map(|line| line.strip_prefix("btime "))
        .and_then(|seconds| seconds.trim().parse().ok())
        .ok_or_else(|| ProcessesUnread {
            why: format!("{} has no readable boot time (btime)", path.display()),
        })
}

pub(crate) fn list() -> Result<Vec<ListedProcess>, ProcessesUnread> {
    list_in(Path::new(PROC), boot_time()?)
}

fn list_in(dir: &Path, boot: u64) -> Result<Vec<ListedProcess>, ProcessesUnread> {
    let failed = |error| unread(dir, error);
    let mut listed = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        if let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
            && let Some(process) = read_process(&entry.path(), pid, boot, Lookup::All)?
        {
            listed.push(process);
        }
    }
    if listed.is_empty() {
        return Err(ProcessesUnread {
            why: format!("{} listed no processes", dir.display()),
        });
    }
    Ok(listed)
}

pub(crate) fn listed(pid: u32) -> Result<Option<ListedProcess>, ProcessesUnread> {
    let dir = Path::new(PROC).join(pid.to_string());
    read_process(&dir, pid, boot_time()?, Lookup::One)
}

enum Lookup {
    All,
    One,
}

fn read_process(
    dir: &Path,
    pid: u32,
    boot: u64,
    lookup: Lookup,
) -> Result<Option<ListedProcess>, ProcessesUnread> {
    let path = dir.join("stat");
    let stat = match std::fs::read(&path) {
        Ok(stat) => stat,
        Err(error)
            if matches!(lookup, Lookup::All) && error.kind() == ErrorKind::PermissionDenied =>
        {
            return Ok(None);
        }
        Err(error)
            if error.kind() == ErrorKind::NotFound
                || error.raw_os_error() == Some(Errno::SRCH.raw_os_error()) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(unread(&path, error)),
    };
    let stat = String::from_utf8_lossy(&stat);
    let command = std::fs::read(dir.join("cmdline")).unwrap_or_default();
    parse_listed(pid, boot, &stat, &command)
        .map(Some)
        .ok_or_else(|| ProcessesUnread {
            why: format!("{} has no readable process record", path.display()),
        })
}

fn parse_listed(pid: u32, boot: u64, stat: &str, command: &[u8]) -> Option<ListedProcess> {
    let (name, fields) = name_and_fields(stat)?;
    let group: i64 = fields.get(GROUP)?.parse().ok()?;
    let ticks: u64 = fields.get(STARTED)?.parse().ok()?;
    let seconds = boot.checked_add(ticks.checked_div(clock_ticks_per_second())?)?;
    let started_at = Timestamp::from_second(seconds.try_into().ok()?).ok()?;
    let pages: u64 = fields.get(RESIDENT_PAGES)?.parse().ok()?;
    let args = String::from_utf8_lossy(command).replace('\0', " ");
    let command = match args.trim() {
        "" => format!("[{name}]"),
        args => args.to_owned(),
    };
    Some(ListedProcess {
        process: StartedProcess { pid, started_at },
        parent: fields.get(PARENT)?.parse().ok()?,
        group: u32::try_from(group).ok(),
        ended: ended(&fields),
        memory_bytes: pages.saturating_mul(page_size() as u64),
        command: command.replace(char::is_control, "?"),
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use rustix::param::{clock_ticks_per_second, page_size};

    use super::{Lookup, Process, list_in, parse_name_and_parent, parse_started, read_process};

    fn stat(state: &str, group: &str) -> String {
        let ticks = 5 * clock_ticks_per_second();
        format!("7 (a) b) {state} 2 {group} 7 0 -1 4 1 0 0 0 1 1 0 0 20 0 1 0 {ticks} 9 12")
    }

    #[test]
    fn the_kernel_lists_ticks_pages_and_arguments_even_with_a_closing_parenthesis_in_the_name() {
        let dir = tempfile::tempdir().unwrap();
        let read = || {
            read_process(dir.path(), 7, 1_000, Lookup::One)
                .unwrap()
                .unwrap()
        };
        std::fs::write(dir.path().join("stat"), stat("S", "4")).unwrap();
        std::fs::write(dir.path().join("cmdline"), b"run\0two  words\0a\nb\0").unwrap();
        let listed = read();
        assert_eq!(listed.process.pid, 7);
        assert_eq!(listed.process.started_at.as_second(), 1_005);
        assert_eq!(listed.parent, 2);
        assert_eq!(listed.group, Some(4));
        assert_eq!(listed.memory_bytes, 12 * page_size() as u64);
        assert_eq!(listed.command, "run two  words a?b");
        assert!(!listed.ended);

        std::fs::write(dir.path().join("stat"), stat("Z", "-1")).unwrap();
        std::fs::write(dir.path().join("cmdline"), "").unwrap();
        let zombie = read();
        assert_eq!(zombie.group, None);
        assert!(zombie.ended);
        assert_eq!(zombie.command, "[a) b]");
    }

    #[test]
    fn only_a_listing_skips_a_process_whose_stat_is_denied() {
        let dir = tempfile::tempdir().unwrap();
        let readable = dir.path().join("7");
        let hidden = dir.path().join("1");
        std::fs::create_dir(&readable).unwrap();
        std::fs::create_dir(&hidden).unwrap();
        std::fs::write(readable.join("stat"), stat("S", "4")).unwrap();
        let path = hidden.join("stat");
        std::fs::write(&path, "").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&path).is_err() {
            let listed = list_in(dir.path(), 0).unwrap();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].process.pid, 7);
            let error = read_process(&hidden, 1, 0, Lookup::One).unwrap_err();
            assert!(error.why.contains(path.to_str().unwrap()), "{error}");
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let error = list_in(dir.path(), 0).unwrap_err();
        assert!(error.why.contains(path.to_str().unwrap()), "{error}");
    }

    #[test]
    fn a_process_that_vanished_is_absent_but_a_broken_stat_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let read = || read_process(dir.path(), 7, 0, Lookup::One);
        assert_eq!(read().unwrap(), None);
        let path = dir.path().join("stat");
        std::fs::write(&path, "7 (cut) S 1").unwrap();
        let error = read().unwrap_err();
        assert!(error.why.contains(path.to_str().unwrap()), "{error}");
        std::fs::write(&path, stat("S", "broken")).unwrap();
        assert!(read().is_err());
    }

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
