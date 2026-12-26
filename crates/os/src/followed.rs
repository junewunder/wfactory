use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::held::{ReadStat, held_in};
use crate::{InUse, JobName, Observed, Process};

const OF_THE_ONE_HIERARCHY: &str = "0::";
const MEMORY_IN_USE: &str = "memory.current";
const PROCESSES: &str = "cgroup.procs";

#[derive(Debug, Clone, Default)]
pub(crate) struct Followed {
    main_processes: Arc<Mutex<BTreeMap<JobName, Process>>>,
}

impl Followed {
    pub(crate) fn still_running(
        &self,
        name: &JobName,
        cgroups: &Path,
        stat_of: ReadStat<'_>,
    ) -> Option<Observed> {
        let process = self.all().get(name).copied()?;
        let running = running_in(&name.systemd_unit(), process, cgroups, stat_of);
        if running.is_none() {
            self.leave(name);
        }
        running
    }

    pub(crate) fn processes_of(&self, name: &JobName, cgroups: &Path) -> Option<Vec<u32>> {
        let process = self.all().get(name).copied()?;
        processes_in(&name.systemd_unit(), process, cgroups)
    }

    pub(crate) fn seen(&self, name: &JobName, observed: &Observed) {
        if let Observed::Running { pid, .. } = observed
            && let Some(process) = Process::running(*pid)
        {
            self.all().insert(name.clone(), process);
        }
    }

    pub(crate) fn leave(&self, name: &JobName) {
        self.all().remove(name);
    }

    fn all(&self) -> MutexGuard<'_, BTreeMap<JobName, Process>> {
        self.main_processes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn processes_in(unit: &str, process: Process, cgroups: &Path) -> Option<Vec<u32>> {
    let of_process = std::fs::read_to_string(format!("/proc/{}/cgroup", process.pid)).ok()?;
    let group = cgroup_of_unit(&of_process, unit)?;
    let mut found = Vec::new();
    let mut groups = vec![cgroups.join(group.trim_start_matches('/'))];
    while let Some(group) = groups.pop() {
        let listed = std::fs::read_to_string(group.join(PROCESSES)).ok()?;
        found.extend(listed.lines().filter_map(|pid| pid.parse::<u32>().ok()));
        let below = std::fs::read_dir(&group).ok()?.filter_map(Result::ok);
        groups.extend(
            below
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| entry.path()),
        );
    }
    Some(found)
}

fn running_in(
    unit: &str,
    process: Process,
    cgroups: &Path,
    stat_of: ReadStat<'_>,
) -> Option<Observed> {
    let of_process = std::fs::read_to_string(format!("/proc/{}/cgroup", process.pid)).ok()?;
    let group = cgroup_of_unit(&of_process, unit)?;
    let in_use = cgroups
        .join(group.trim_start_matches('/'))
        .join(MEMORY_IN_USE);
    let with_files = std::fs::read_to_string(in_use).ok()?.trim().parse().ok()?;
    let held = held_in(Some(group), stat_of).ok();
    process.still_runs().then_some(Observed::Running {
        pid: process.pid,
        memory_in_use: Some(InUse { with_files, held }),
    })
}

fn cgroup_of_unit<'text>(cgroups: &'text str, unit: &str) -> Option<&'text str> {
    let path = cgroups
        .lines()
        .find_map(|line| line.strip_prefix(OF_THE_ONE_HIERARCHY))?;
    let mut end = 0;
    for part in path.split_inclusive('/') {
        end += part.len();
        let part = part.trim_end_matches('/');
        if part == unit {
            return path.get(..end).map(|path| path.trim_end_matches('/'));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Followed, MEMORY_IN_USE, cgroup_of_unit, processes_in, running_in};
    use crate::held::CGROUPS;
    use crate::{InUse, JobName, Observed, Process};

    const HOLDS_9: &str = "anon 5\nfile 104\nkernel 3\nsock 1\ninactive_file 90\nactive_file 12\nslab_reclaimable 2\n";

    fn unread(_: &str) -> Result<String, String> {
        Err(String::from("not read"))
    }

    #[test]
    fn a_units_control_group_is_found_also_from_a_group_below_it() {
        let of = |path: &str| {
            cgroup_of_unit(&format!("0::{path}\n"), "wf-a-1.service").map(String::from)
        };
        let unit = Some(String::from("/user.slice/app.slice/wf-a-1.service"));
        assert_eq!(of("/user.slice/app.slice/wf-a-1.service"), unit);
        assert_eq!(of("/user.slice/app.slice/wf-a-1.service/below"), unit);
        assert_eq!(of("/user.slice/app.slice/wf-a-12.service"), None);
        assert_eq!(of("/user.slice/session.scope"), None);
        assert_eq!(
            cgroup_of_unit("4:memory:/wf-a-1.service\n", "wf-a-1.service"),
            None
        );
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "reads from /proc in which control group a process runs"
    )]
    fn the_processes_of_a_unit_include_those_of_the_groups_below_it() {
        let own = Process::running(std::process::id()).unwrap();
        let cgroups = std::fs::read_to_string("/proc/self/cgroup").unwrap();
        let group = cgroups.trim().strip_prefix("0::").unwrap();
        let unit = group.rsplit('/').next().unwrap();
        let root = tempfile::tempdir().unwrap();
        assert_eq!(processes_in(unit, own, root.path()), None, "not listed");
        let dir = root.path().join(group.trim_start_matches('/'));
        std::fs::create_dir_all(dir.join("below")).unwrap();
        std::fs::write(dir.join("cgroup.procs"), "7\n8\n").unwrap();
        std::fs::write(dir.join("below/cgroup.procs"), "9\n").unwrap();
        assert_eq!(processes_in(unit, own, root.path()), Some(vec![7, 8, 9]));
        assert_eq!(processes_in("another.service", own, root.path()), None);
    }

    fn innermost_that_counts_memory(group: &str) -> &str {
        Path::new(group)
            .ancestors()
            .find(|group| Path::new(CGROUPS).join(group).join(MEMORY_IN_USE).is_file())
            .and_then(|group| group.file_name()?.to_str())
            .unwrap()
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "reads from /proc in which control group a process runs"
    )]
    fn a_later_process_with_the_main_processs_number_is_not_taken_for_it() {
        let own = Process::running(std::process::id()).unwrap();
        let cgroups = std::fs::read_to_string("/proc/self/cgroup").unwrap();
        let root = Path::new(CGROUPS);
        let unit = innermost_that_counts_memory(cgroups.trim().strip_prefix("0::/").unwrap());
        assert!(
            matches!(running_in(unit, own, root, &unread), Some(Observed::Running { pid, .. }) if pid == own.pid),
            "{cgroups}"
        );
        let earlier = Process {
            started: own.started - 1,
            ..own
        };
        assert_eq!(running_in(unit, earlier, root, &unread), None);
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "reads from /proc in which control group a process runs"
    )]
    fn a_followed_job_is_told_with_what_it_holds_and_without_it_only_where_that_cannot_be_read() {
        let own = Process::running(std::process::id()).unwrap();
        let cgroups = std::fs::read_to_string("/proc/self/cgroup").unwrap();
        let group = cgroups.trim().strip_prefix("0::").unwrap();
        let unit = group.rsplit('/').next().unwrap();
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(group.trim_start_matches('/'));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("memory.current"), "113\n").unwrap();
        let running = |held| {
            Some(Observed::Running {
                pid: own.pid,
                memory_in_use: Some(InUse {
                    with_files: 113,
                    held,
                }),
            })
        };
        let stat_of = |asked: &str| {
            assert_eq!(asked, group);
            Ok(String::from(HOLDS_9))
        };
        assert_eq!(
            running_in(unit, own, root.path(), &stat_of),
            running(Some(9))
        );
        assert_eq!(running_in(unit, own, root.path(), &unread), running(None));
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "reads from /proc in which control group a process runs"
    )]
    fn a_running_process_outside_the_jobs_unit_is_not_taken_for_the_job() {
        let name = JobName::new("wf-followed-never-started").unwrap();
        let own = Process::running(std::process::id()).unwrap();
        let followed = Followed::default();
        let seen = Observed::Running {
            pid: own.pid,
            memory_in_use: None,
        };
        followed.seen(&name, &seen);
        assert_eq!(
            followed.still_running(&name, Path::new(CGROUPS), &unread),
            None
        );
        assert!(followed.all().is_empty());
    }
}
