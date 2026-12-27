use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

use crate::run::{Ran, run};
use crate::{System, process};

const ENV: &str = "env";
const PS: &str = "ps";
const IN_ONE_LANGUAGE_AND_ZONE: [&str; 2] = ["LC_ALL=C", "TZ=UTC0"];
const WITH_ITS_WHOLE_COMMAND: &str = "-ww";
const EVERY_PROCESS: &str = "-A";
const ONE_PROCESS: &str = "-p";
const NONE_SUCH: i32 = 1;
const COLUMNS: [&str; 7] = [
    "pid=", "ppid=", "pgid=", "rss=", "stat=", "lstart=", "args=",
];
const WORDS_OF_A_START: usize = 5;
const START_FORMAT: &str = "%a %b %d %H:%M:%S %Y";
const RSS_UNIT_BYTES: u64 = 1024;
const ENDED_STATES: [char; 3] = ['Z', 'X', 'x'];
const PS_ANSWERS_WITHIN: Duration = Duration::from_secs(5);

pub const START_READ_LATE_BY_AT_MOST: SignedDuration = SignedDuration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StartedProcess {
    pub pid: u32,
    pub started_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedProcess {
    pub process: StartedProcess,
    pub parent: u32,
    pub group: Option<u32>,
    pub ended: bool,
    pub memory_bytes: u64,
    pub command: String,
}

impl StartedProcess {
    pub(crate) fn is_the_one(self, seen: StartedProcess) -> bool {
        let apart = self.started_at.duration_since(seen.started_at).abs();
        self.pid == seen.pid && apart <= START_READ_LATE_BY_AT_MOST
    }
}

impl ListedProcess {
    pub fn has_run_since(&self, at: Timestamp) -> bool {
        let started_after = self.process.started_at.duration_since(at);
        !self.ended && started_after <= START_READ_LATE_BY_AT_MOST
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the processes of this machine cannot be listed: {why}")]
pub struct ProcessesUnread {
    pub why: String,
}

pub trait Processes {
    fn list(&self) -> Result<Vec<ListedProcess>, ProcessesUnread>;

    fn process(&self, pid: u32) -> Result<Option<ListedProcess>, ProcessesUnread> {
        let listed = self.list()?;
        Ok(listed.into_iter().find(|listed| listed.process.pid == pid))
    }
}

#[derive(Debug, Clone)]
pub struct Ps {
    program: Option<PathBuf>,
}

impl Default for Ps {
    fn default() -> Ps {
        match System::HERE {
            System::Linux => Ps { program: None },
            System::MacOs => Ps::at(Path::new(PS)),
        }
    }
}

impl Ps {
    pub fn at(program: &Path) -> Ps {
        Ps {
            program: Some(program.to_owned()),
        }
    }

    fn asked_for(program: &Path, which: &[&str]) -> Result<Ran, ProcessesUnread> {
        let args: Vec<OsString> = IN_ONE_LANGUAGE_AND_ZONE
            .iter()
            .map(OsString::from)
            .chain([OsString::from(program)])
            .chain(
                [WITH_ITS_WHOLE_COMMAND]
                    .iter()
                    .chain(which)
                    .map(OsString::from),
            )
            .chain(
                COLUMNS
                    .iter()
                    .flat_map(|column| ["-o", column])
                    .map(OsString::from),
            )
            .collect();
        run(Path::new(ENV), &args, PS_ANSWERS_WITHIN)
            .map_err(|error| ProcessesUnread { why: error.why() })
    }
}

impl Processes for Ps {
    fn list(&self) -> Result<Vec<ListedProcess>, ProcessesUnread> {
        match &self.program {
            Some(program) => listed_by(&Self::asked_for(program, &[EVERY_PROCESS])?),
            None => process::list(),
        }
    }

    fn process(&self, pid: u32) -> Result<Option<ListedProcess>, ProcessesUnread> {
        if pid == 0 || i32::try_from(pid).is_err() {
            return Ok(None);
        }
        let Some(program) = &self.program else {
            return process::listed(pid);
        };
        let ran = Self::asked_for(program, &[ONE_PROCESS, &pid.to_string()])?;
        if says_there_is_none(&ran) {
            return Ok(None);
        }
        let listed = listed_by(&ran)?;
        Ok(listed.into_iter().find(|listed| listed.process.pid == pid))
    }
}

fn listed_by(ran: &Ran) -> Result<Vec<ListedProcess>, ProcessesUnread> {
    if !ran.succeeded() {
        return Err(ProcessesUnread { why: failed(ran) });
    }
    parse_ps(&ran.stdout)
}

fn says_there_is_none(ran: &Ran) -> bool {
    ran.code == Some(NONE_SUCH) && ran.stdout.trim().is_empty() && ran.stderr.trim().is_empty()
}

fn failed(ran: &Ran) -> String {
    let how = ran.code.map_or_else(
        || String::from("ps was ended by a signal"),
        |code| format!("ps exited with {code}"),
    );
    match ran.stderr.trim() {
        "" => how,
        said => format!("{how}: {said}"),
    }
}

pub fn parse_ps(listing: &str) -> Result<Vec<ListedProcess>, ProcessesUnread> {
    let listed = listing
        .lines()
        .zip(1..)
        .filter(|(line, _)| !line.trim().is_empty())
        .map(|(line, number)| {
            parse_line(line).map_err(|column| ProcessesUnread {
                why: format!("line {number} of what ps printed has no {column} that can be read"),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    if listed.is_empty() {
        return Err(ProcessesUnread {
            why: String::from("ps listed no process, not even itself"),
        });
    }
    Ok(listed)
}

fn parse_line(line: &str) -> Result<ListedProcess, &'static str> {
    let mut rest = line;
    let pid = number(&mut rest).ok_or("pid")?;
    let parent = number(&mut rest).ok_or("parent")?;
    let group: i64 = number(&mut rest).ok_or("process group")?;
    let memory: u64 = number(&mut rest).ok_or("memory")?;
    let state = next_word(&mut rest).ok_or("state")?;
    let start: Vec<&str> = (0..WORDS_OF_A_START)
        .map_while(|_| next_word(&mut rest))
        .collect();
    let started_at = DateTime::strptime(START_FORMAT, start.join(" "))
        .and_then(|start| TimeZone::UTC.to_timestamp(start))
        .map_err(|_| "start time")?;
    Ok(ListedProcess {
        process: StartedProcess { pid, started_at },
        parent,
        group: u32::try_from(group).ok(),
        ended: state.starts_with(ENDED_STATES),
        memory_bytes: memory.saturating_mul(RSS_UNIT_BYTES),
        command: rest.trim().to_owned(),
    })
}

fn number<N: std::str::FromStr>(rest: &mut &str) -> Option<N> {
    next_word(rest)?.parse().ok()
}

fn next_word<'line>(rest: &mut &'line str) -> Option<&'line str> {
    let line = rest.trim_start();
    let end = line.find(char::is_whitespace).unwrap_or(line.len());
    let (word, after) = line.split_at(end);
    *rest = after;
    (!word.is_empty()).then_some(word)
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use jiff::{SignedDuration, Timestamp};

    use super::{
        ListedProcess, Processes, Ps, START_READ_LATE_BY_AT_MOST, StartedProcess, parse_ps,
    };

    const FROM_MACOS: &str = "\
    1     0     1  21840 Ss   Thu Dec  3 08:15:02 2026     /sbin/launchd
  612     1   612 104512 S    Thu Dec  3 08:16:40 2026     /Applications/Some App.app/Contents/MacOS/Some App --title two  spaces
 4180   612  4180   2064 S+   Wed Dec 23 23:59:59 2026     report --since Thu Dec  3 08:15:02 2026 7 7 7
 4191  4180  4180      0 Z+   Thu Dec 24 09:01:02 2026     <defunct>
";

    fn at(time: &str) -> Timestamp {
        time.parse().unwrap()
    }

    #[test]
    fn a_macos_listing_is_read_right_whatever_a_command_line_holds() {
        let listed = |pid, parent, group, memory_kib: u64, started, ended, command: &str| {
            let started_at = at(started);
            ListedProcess {
                process: StartedProcess { pid, started_at },
                parent,
                group: Some(group),
                ended,
                memory_bytes: memory_kib * 1024,
                command: command.to_owned(),
            }
        };
        let spaces = "/Applications/Some App.app/Contents/MacOS/Some App --title two  spaces";
        let date = "report --since Thu Dec  3 08:15:02 2026 7 7 7";
        assert_eq!(
            parse_ps(FROM_MACOS).unwrap(),
            [
                listed(
                    1,
                    0,
                    1,
                    21_840,
                    "2026-12-03T08:15:02Z",
                    false,
                    "/sbin/launchd"
                ),
                listed(612, 1, 612, 104_512, "2026-12-03T08:16:40Z", false, spaces),
                listed(4180, 612, 4180, 2_064, "2026-12-23T23:59:59Z", false, date),
                listed(
                    4191,
                    4180,
                    4180,
                    0,
                    "2026-12-24T09:01:02Z",
                    true,
                    "<defunct>"
                ),
            ]
        );
    }

    #[test]
    fn a_listing_that_cannot_be_read_whole_is_no_listing() {
        let why = |listing: &str| parse_ps(listing).unwrap_err().why;
        assert_eq!(why("\n"), "ps listed no process, not even itself");
        let no_start = format!("{FROM_MACOS} 9 1 9 0 S secret command line\n");
        assert_eq!(
            why(&no_start),
            "line 5 of what ps printed has no start time that can be read"
        );
    }

    #[test]
    fn a_process_that_started_after_a_moment_has_not_run_since_it() {
        let listed = parse_ps(FROM_MACOS).unwrap();
        let [_, _, running, ended] = listed.as_slice() else {
            panic!("{listed:?}");
        };
        let started_at = running.process.started_at;
        assert!(running.has_run_since(started_at));
        assert!(running.has_run_since(started_at - START_READ_LATE_BY_AT_MOST));
        let earlier = started_at - START_READ_LATE_BY_AT_MOST - SignedDuration::from_millis(1);
        assert!(!running.has_run_since(earlier));
        assert!(!ended.has_run_since(ended.process.started_at));
    }

    #[test]
    fn this_machines_ps_tells_a_running_child_from_one_that_ended_and_was_not_reaped() {
        let now = || {
            let file = tempfile::NamedTempFile::new().unwrap();
            let written = file.as_file().metadata().unwrap().modified().unwrap();
            Timestamp::try_from(written).unwrap()
        };
        let before = now();
        let mut child = Command::new("cat")
            .arg("-")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let after = now();
        let ps = Ps::default();
        let running = ps.process(child.id()).unwrap().unwrap();
        assert_eq!(running.parent, std::process::id());
        assert_eq!(running.command, "cat -");
        assert!(running.has_run_since(after), "{running:?}");
        let long_before = before - SignedDuration::from_secs(10);
        assert!(!running.has_run_since(long_before), "{running:?}");

        drop(child.stdin.take());
        let ended = std::iter::repeat_with(|| ps.process(child.id()).unwrap().unwrap())
            .take(500)
            .find(|listed| listed.ended)
            .unwrap();
        assert!(!ended.has_run_since(after));
        child.wait().unwrap();
        assert_eq!(ps.process(child.id()).unwrap(), None);
    }

    #[test]
    fn a_look_at_one_process_asks_ps_for_no_other() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("ps");
        let asked = dir.path().join("asked");
        let script = format!("#!/bin/sh\necho \"$*\" >> {}\nexit 1\n", asked.display());
        crate::write_program(&program, script).unwrap();
        let ps = Ps::at(&program);
        assert_eq!(ps.process(612).unwrap(), None);
        assert_eq!(ps.process(u32::MAX).unwrap(), None);
        assert_eq!(ps.process(0).unwrap(), None);
        let asked = std::fs::read_to_string(&asked).unwrap();
        assert!(asked.starts_with("-ww -p 612 -o pid= "), "{asked}");
        assert_eq!(asked.lines().count(), 1, "{asked}");
        assert_eq!(ps.list().unwrap_err().why, "ps exited with 1");
    }

    #[test]
    fn a_ps_that_fails_says_why_and_never_that_a_process_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("ps");
        let script =
            format!("#!/bin/sh\ncat <<'END'\n{FROM_MACOS}END\necho 'no access' >&2\nexit 3\n");
        crate::write_program(&program, script).unwrap();
        let unread = Ps::at(&program).process(1).unwrap_err();
        assert_eq!(unread.why, "ps exited with 3: no access");
        crate::write_program(&program, "#!/bin/sh\necho 'no access' >&2\nexit 1\n").unwrap();
        let unread = Ps::at(&program).process(1).unwrap_err();
        assert_eq!(unread.why, "ps exited with 1: no access");

        let nowhere = Ps::at(&dir.path().join("nowhere"));
        let why = nowhere.process(1).unwrap_err().why;
        assert!(why.starts_with("ps exited with 127: "), "{why}");
    }
}
