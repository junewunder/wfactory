use std::collections::BTreeSet;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::run::call_ended;
use crate::{HeldPeak, InUse, ListedProcess, Processes, READINGS_APART};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct JobMemory {
    pub(crate) bytes: u64,
    pub(crate) largest: Option<u32>,
    pub(crate) read_at: Timestamp,
}

impl JobMemory {
    pub(crate) fn read(processes: &dyn Processes, leader: u32) -> Result<JobMemory, String> {
        let listed = processes.list().map_err(|unread| unread.to_string())?;
        Ok(JobMemory::of(&listed, leader, held_by, call_ended()))
    }

    fn of(
        listed: &[ListedProcess],
        leader: u32,
        held_by: impl Fn(&ListedProcess) -> Option<u64>,
        read_at: Timestamp,
    ) -> JobMemory {
        let held: Vec<(u64, u32)> = processes_of_the_job(listed, leader)
            .filter_map(|listed| Some((held_by(listed)?, listed.process.pid)))
            .collect();
        JobMemory {
            bytes: held
                .iter()
                .fold(0, |sum, (bytes, _)| sum.saturating_add(*bytes)),
            largest: held.iter().max().map(|(_, pid)| *pid),
            read_at,
        }
    }
}

fn processes_of_the_job(
    listed: &[ListedProcess],
    leader: u32,
) -> impl Iterator<Item = &ListedProcess> {
    let mut pids: BTreeSet<u32> = listed
        .iter()
        .filter(|listed| listed.group == Some(leader) || listed.process.pid == leader)
        .map(|listed| listed.process.pid)
        .collect();
    loop {
        let before = pids.len();
        for listed in listed {
            if pids.contains(&listed.parent) {
                pids.insert(listed.process.pid);
            }
        }
        if pids.len() == before {
            break;
        }
    }
    listed
        .iter()
        .filter(move |listed| !listed.ended && pids.contains(&listed.process.pid))
}

#[cfg(target_os = "macos")]
fn held_by(listed: &ListedProcess) -> Option<u64> {
    use libproc::pid_rusage::{RUsageInfoV2, pidrusage};
    use rustix::io::Errno;
    use rustix::process::{Pid, test_kill_process};

    let pid = listed.process.pid.cast_signed();
    if let Ok(usage) = pidrusage::<RUsageInfoV2>(pid) {
        return Some(usage.ri_phys_footprint);
    }
    let is_gone = Pid::from_raw(pid).map(test_kill_process) == Some(Err(Errno::SRCH));
    (!is_gone).then_some(listed.memory_bytes)
}

#[cfg(not(target_os = "macos"))]
fn held_by(listed: &ListedProcess) -> Option<u64> {
    Some(listed.memory_bytes)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct MemoryRead {
    now: Option<u64>,
    peak: u64,
    read_at: Timestamp,
    had_gap: bool,
}

impl MemoryRead {
    pub(crate) fn first(memory: &JobMemory, launched_at: Timestamp) -> MemoryRead {
        MemoryRead {
            now: None,
            peak: 0,
            read_at: launched_at,
            had_gap: false,
        }
        .and(memory)
    }

    pub(crate) fn and(self, memory: &JobMemory) -> MemoryRead {
        let gap = memory.read_at.duration_since(self.read_at);
        MemoryRead {
            now: Some(memory.bytes),
            peak: self.peak.max(memory.bytes),
            read_at: memory.read_at,
            had_gap: self.had_gap || gap > READINGS_APART,
        }
    }

    pub(crate) fn unread_now(self) -> MemoryRead {
        MemoryRead { now: None, ..self }
    }

    pub(crate) fn now(&self) -> Option<u64> {
        self.now
    }

    pub(crate) fn peak(&self) -> Option<u64> {
        (self.peak > 0).then_some(self.peak)
    }

    pub(crate) fn in_use(&self) -> Option<InUse> {
        self.now.map(|bytes| InUse {
            with_files: bytes,
            held: Some(bytes),
        })
    }

    pub(crate) fn held_peak(&self) -> HeldPeak {
        HeldPeak {
            bytes: self.peak,
            read_at: self.read_at,
            had_gap: self.had_gap,
        }
    }
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};

    use super::{JobMemory, MemoryRead};
    use crate::{ListedProcess, READINGS_APART, StartedProcess};

    const LEADER: u32 = 10;

    fn process(pid: u32, parent: u32, group: u32, memory_bytes: u64) -> ListedProcess {
        ListedProcess {
            process: StartedProcess {
                pid,
                started_at: Timestamp::UNIX_EPOCH,
            },
            parent,
            group: Some(group),
            ended: false,
            memory_bytes,
            command: String::from("made-up"),
        }
    }

    fn read(
        listed: &[ListedProcess],
        held_by: impl Fn(&ListedProcess) -> Option<u64>,
    ) -> JobMemory {
        JobMemory::of(listed, LEADER, held_by, Timestamp::UNIX_EPOCH)
    }

    #[test]
    fn a_job_holds_what_its_group_and_all_below_it_hold_and_nothing_of_a_stranger() {
        let mut unreaped = process(14, LEADER, LEADER, 1000);
        unreaped.ended = true;
        let listed = [
            process(13, 12, 12, 8),
            process(12, LEADER, 12, 4),
            process(LEADER, 5, LEADER, 1),
            process(11, 1, LEADER, 2),
            unreaped,
            process(5, 1, 5, 1000),
            process(20, 5, 20, 1000),
        ];
        let memory = read(&listed, |listed| Some(listed.memory_bytes));
        assert_eq!((memory.bytes, memory.largest), (15, Some(13)));
    }

    #[test]
    fn a_process_gone_between_the_listing_and_its_measuring_counts_as_nothing() {
        let listed = [
            process(LEADER, 5, LEADER, 1),
            process(11, LEADER, LEADER, 100),
            process(12, LEADER, LEADER, 2),
        ];
        let but_11 =
            |listed: &ListedProcess| (listed.process.pid != 11).then_some(listed.memory_bytes);
        let memory = read(&listed, but_11);
        assert_eq!((memory.bytes, memory.largest), (3, Some(12)));
        let none_left = read(&listed, |_| None);
        assert_eq!((none_left.bytes, none_left.largest), (0, None));
    }

    #[test]
    fn a_peak_outlasts_what_is_held_now_and_says_when_it_was_not_read_closely() {
        let at = |bytes, seconds| JobMemory {
            bytes,
            largest: None,
            read_at: Timestamp::UNIX_EPOCH + SignedDuration::from_secs(seconds),
        };
        let read = MemoryRead::first(&at(7, 1), Timestamp::UNIX_EPOCH).and(&at(3, 2));
        assert_eq!((read.now(), read.peak()), (Some(3), Some(7)));
        let unread = read.unread_now();
        assert_eq!((unread.in_use(), unread.peak()), (None, Some(7)));
        assert!(!unread.held_peak().had_gap);
        let late = 3 + READINGS_APART.as_secs();
        assert!(unread.and(&at(3, late)).held_peak().had_gap);
        let gone_before_the_first_look = MemoryRead::first(&at(0, 1), Timestamp::UNIX_EPOCH);
        assert_eq!(gone_before_the_first_look.peak(), None);
        assert!(
            MemoryRead::first(&at(3, late), Timestamp::UNIX_EPOCH)
                .held_peak()
                .had_gap
        );
    }
}
