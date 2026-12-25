use std::os::unix::fs::MetadataExt;
use std::path::Path;

use serde::Serialize;

use crate::name::JobName;

pub const PROC_LOCKS: &str = "/proc/locks";
pub(crate) const READINGS_OF_LOCKS: usize = 4;
const BLOCKED_MARK: &str = "->";
const SERVICE_SUFFIX: &str = ".service";

const _: () = assert!(
    READINGS_OF_LOCKS > 1,
    "the kernel hands /proc/locks over a page at a time, so one reading can miss a process that holds a lock: keep READINGS_OF_LOCKS above 1"
);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct FlockHolders {
    pub holding: Vec<u32>,
    pub waiting: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Flock {
    pub(crate) pid: u32,
    pub(crate) inode: u64,
    pub(crate) blocked: bool,
}

impl Flock {
    fn parse(line: &str) -> Option<Flock> {
        let mut words = line.split_whitespace().skip(1).peekable();
        let blocked = words.next_if_eq(&BLOCKED_MARK).is_some();
        let words: Vec<&str> = words.collect();
        let ["FLOCK", _advisory, _mode, pid, id, ..] = words[..] else {
            return None;
        };
        Some(Flock {
            pid: pid.parse().ok()?,
            inode: id.rsplit(':').next()?.parse().ok()?,
            blocked,
        })
    }
}

pub(crate) fn flocks(locks: &str) -> impl Iterator<Item = Flock> + '_ {
    locks.lines().filter_map(Flock::parse)
}

pub fn parse_flock_holders(locks: &str, inode: u64) -> FlockHolders {
    let mut holders = FlockHolders::default();
    for flock in flocks(locks).filter(|flock| flock.inode == inode) {
        let into = if flock.blocked {
            &mut holders.waiting
        } else {
            &mut holders.holding
        };
        if !into.contains(&flock.pid) {
            into.push(flock.pid);
        }
    }
    holders
}

impl FlockHolders {
    fn and(mut self, other: FlockHolders) -> FlockHolders {
        for (into, from) in [
            (&mut self.holding, other.holding),
            (&mut self.waiting, other.waiting),
        ] {
            for pid in from {
                if !into.contains(&pid) {
                    into.push(pid);
                }
            }
        }
        self
    }
}

fn named_in_any_of(
    mut readings: impl Iterator<Item = std::io::Result<String>>,
    inode: u64,
) -> std::io::Result<FlockHolders> {
    readings.try_fold(FlockHolders::default(), |found, locks| {
        Ok(found.and(parse_flock_holders(&locks?, inode)))
    })
}

pub fn read_flock_holders(path: &Path) -> std::io::Result<FlockHolders> {
    let inode = std::fs::metadata(path)?.ino();
    let path = std::fs::canonicalize(path)?;
    let readings = std::iter::repeat_with(|| std::fs::read_to_string(PROC_LOCKS));
    let found = named_in_any_of(readings.take(READINGS_OF_LOCKS), inode)?;
    let opened = |pid: &u32| has_open(*pid, &path);
    Ok(FlockHolders {
        holding: found.holding.into_iter().filter(opened).collect(),
        waiting: found.waiting.into_iter().filter(opened).collect(),
    })
}

fn has_open(pid: u32, path: &Path) -> bool {
    let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    fds.filter_map(Result::ok)
        .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|target| target == path))
}

fn parse_job_of_cgroup(cgroup: &str) -> Option<JobName> {
    cgroup.lines().find_map(|line| {
        line.rsplit('/')
            .find_map(|part| part.strip_suffix(SERVICE_SUFFIX))
            .and_then(|name| JobName::new(name).ok())
    })
}

pub(crate) fn read_job_of_process(pid: u32) -> Option<JobName> {
    parse_job_of_cgroup(&std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?)
}

#[cfg(test)]
mod tests {
    use super::{FlockHolders, named_in_any_of, parse_flock_holders, parse_job_of_cgroup};

    #[test]
    fn a_holder_or_waiter_the_kernel_skipped_in_all_readings_but_one_is_still_named() {
        let named = "7: FLOCK  ADVISORY  READ  4242 fd:01:917 0 EOF
7: -> FLOCK  ADVISORY  WRITE 5151 fd:01:917 0 EOF
";
        let skipped = "6: FLOCK  ADVISORY  WRITE 8484 fd:01:918 0 EOF\n";
        for at in 0..3 {
            let readings =
                (0..3).map(|reading| Ok(String::from(if reading == at { named } else { skipped })));
            assert_eq!(
                named_in_any_of(readings, 917).unwrap(),
                FlockHolders {
                    holding: vec![4242],
                    waiting: vec![5151],
                },
                "the kernel hands /proc/locks over a page at a time, so a lock let go between two pages hides another one, and never invents one: believe every reading that names a process"
            );
        }
    }

    #[test]
    fn a_flocks_holders_and_waiters_are_read_from_the_lines_naming_its_inode_on_any_device() {
        let locks = "1: FLOCK  ADVISORY  WRITE 4242 fd:01:917 0 EOF
1: -> FLOCK  ADVISORY  READ  5151 fd:01:917 0 EOF
1: -> FLOCK  ADVISORY  WRITE 6262 fd:01:917 0 EOF
2: POSIX  ADVISORY  WRITE 7373 fd:01:917 0 EOF
3: FLOCK  ADVISORY  WRITE 8484 fd:01:918 0 EOF
4: OFDLCK ADVISORY  READ  -1 fd:01:917 0 EOF
5: FLOCK  ADVISORY  WRITE 9595 00:26:917 0 EOF
6: FLOCK  ADVISORY  WRITE 1111 00:26:9170 0 EOF
";
        assert_eq!(
            parse_flock_holders(locks, 917),
            FlockHolders {
                holding: vec![4242, 9595],
                waiting: vec![5151, 6262],
            }
        );
    }

    #[test]
    fn a_process_in_a_jobs_service_names_the_job_and_one_outside_names_none() {
        assert_eq!(
            parse_job_of_cgroup(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/wf-0a1b2c3d-7.service\n"
            )
            .map(|name| name.to_string()),
            Some(String::from("wf-0a1b2c3d-7"))
        );
        assert_eq!(
            parse_job_of_cgroup(
                "0::/user.slice/user-1000.slice/user@1000.service/session.slice/term.scope\n"
            ),
            None
        );
    }
}
