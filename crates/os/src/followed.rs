use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::{JobName, Observed, Process};

const CGROUPS: &str = "/sys/fs/cgroup";
const OF_THE_ONE_HIERARCHY: &str = "0::";
const MEMORY_IN_USE: &str = "memory.current";

#[derive(Debug, Clone, Default)]
pub(crate) struct Followed {
    main_processes: Arc<Mutex<BTreeMap<JobName, Process>>>,
}

impl Followed {
    pub(crate) fn still_running(&self, name: &JobName) -> Option<Observed> {
        let process = self.all().get(name).copied()?;
        let running = running_in(&name.systemd_unit(), process);
        if running.is_none() {
            self.leave(name);
        }
        running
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

fn running_in(unit: &str, process: Process) -> Option<Observed> {
    let cgroups = std::fs::read_to_string(format!("/proc/{}/cgroup", process.pid)).ok()?;
    let unit = cgroup_of_unit(&cgroups, unit)?;
    let in_use = std::fs::read_to_string(format!("{CGROUPS}{unit}/{MEMORY_IN_USE}")).ok()?;
    let memory_in_use = Some(in_use.trim().parse().ok()?);
    process.still_runs().then_some(Observed::Running {
        pid: process.pid,
        memory_in_use,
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
    use super::{Followed, cgroup_of_unit, running_in};
    use crate::{JobName, Observed, Process};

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
    fn a_later_process_with_the_main_processs_number_is_not_taken_for_it() {
        let own = Process::running(std::process::id()).unwrap();
        let cgroups = std::fs::read_to_string("/proc/self/cgroup").unwrap();
        let unit = cgroups.trim().rsplit('/').next().unwrap();
        assert!(
            matches!(running_in(unit, own), Some(Observed::Running { pid, .. }) if pid == own.pid),
            "{cgroups}"
        );
        let earlier = Process {
            started: own.started - 1,
            ..own
        };
        assert_eq!(running_in(unit, earlier), None);
    }

    #[test]
    fn a_running_process_outside_the_jobs_unit_is_not_taken_for_the_job() {
        let name = JobName::new("wf-followed-never-started").unwrap();
        let own = Process::running(std::process::id()).unwrap();
        let followed = Followed::default();
        let seen = Observed::Running {
            pid: own.pid,
            memory_in_use: None,
        };
        followed.seen(&name, &seen);
        assert_eq!(followed.still_running(&name), None);
        assert!(followed.all().is_empty());
    }
}
